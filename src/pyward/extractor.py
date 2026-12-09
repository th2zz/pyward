"""Pass 1: Per-file Python AST fact extractor."""

from __future__ import annotations

import ast
import builtins
import json
from collections.abc import Iterator, Sequence
from dataclasses import dataclass, field

from pyward.models import (
    RawCallSite,
    RawDecorator,
    RawDynamicEscape,
    RawImport,
    RawInherit,
    RawModuleFacts,
    RawParameter,
    RawRef,
    RawSymbol,
)

# Standard builtins ignored for `refs` noise reduction (dynamic escapes still inspect calls).
_IGNORED_BUILTINS: frozenset[str] = frozenset(dir(builtins))


def _visibility(name: str) -> str:
    if name.startswith("__") and not name.endswith("__"):
        return "private"
    if name.startswith("_") and not name.endswith("__"):
        return "internal"
    return "public"


def _is_dunder(name: str) -> bool:
    return name.startswith("__") and name.endswith("__") and len(name) > 4


def _dotted_name(node: ast.AST | None) -> str | None:
    if isinstance(node, ast.Name):
        return node.id
    if isinstance(node, ast.Attribute):
        prefix = _dotted_name(node.value)
        if prefix is not None:
            return f"{prefix}.{node.attr}"
    return None


def _is_overload_decorator(dec: ast.expr) -> bool:
    dotted = _dotted_name(dec.func if isinstance(dec, ast.Call) else dec)
    if dotted is None:
        return False
    return dotted == "overload" or dotted.endswith(".overload")


def _extract_literal_value(node: ast.expr) -> tuple[bool, object]:
    if isinstance(node, ast.Constant):
        if isinstance(node.value, (str, int, float, bool)) or node.value is None:
            return True, node.value
    if isinstance(node, (ast.List, ast.Tuple)):
        items: list[object] = []
        for elt in node.elts:
            ok, val = _extract_literal_value(elt)
            if not ok:
                return False, None
            items.append(val)
        return True, items
    return False, None


def _contains_string_or_fstring(node: ast.AST) -> bool:
    if isinstance(node, ast.JoinedStr):
        return True
    if isinstance(node, ast.Constant) and isinstance(node.value, str):
        return True
    if isinstance(node, ast.BinOp) and isinstance(node.op, ast.Add):
        return _contains_string_or_fstring(node.left) or _contains_string_or_fstring(node.right)
    return False


def _classify_arg_expr(node: ast.expr) -> dict[str, object]:
    if isinstance(node, ast.JoinedStr):
        return {"kind": "fstring", "expr": ast.unparse(node)}
    if isinstance(node, ast.BinOp) and isinstance(node.op, ast.Add):
        if _contains_string_or_fstring(node):
            return {"kind": "str_concat", "expr": ast.unparse(node)}
    if isinstance(node, ast.BinOp) and isinstance(node.op, ast.Mod):
        if _contains_string_or_fstring(node.left):
            return {"kind": "str_format", "expr": ast.unparse(node)}
    if (
        isinstance(node, ast.Call)
        and isinstance(node.func, ast.Attribute)
        and node.func.attr == "format"
        and _contains_string_or_fstring(node.func.value)
    ):
        return {"kind": "str_format", "expr": ast.unparse(node)}
    if isinstance(node, ast.Starred):
        return {"kind": "starred", "expr": ast.unparse(node)}
    ok, val = _extract_literal_value(node)
    if ok:
        return {"kind": "literal", "value": val}
    if isinstance(node, ast.Name):
        return {"kind": "name", "expr": node.id}
    if isinstance(node, ast.Call):
        return {"kind": "call", "expr": ast.unparse(node)}
    return {"kind": "other", "expr": ast.unparse(node)}


def _is_main_guard(test: ast.expr) -> bool:
    if not isinstance(test, ast.Compare) or len(test.ops) != 1 or len(test.comparators) != 1:
        return False
    if not isinstance(test.ops[0], ast.Eq):
        return False
    left, right = test.left, test.comparators[0]
    is_left_name = isinstance(left, ast.Name) and left.id == "__name__"
    is_right_main = isinstance(right, ast.Constant) and right.value == "__main__"
    is_right_name = isinstance(right, ast.Name) and right.id == "__name__"
    is_left_main = isinstance(left, ast.Constant) and left.value == "__main__"
    return (is_left_name and is_right_main) or (is_right_name and is_left_main)


def _summarize_decorator_args(call: ast.Call) -> str:
    pos_args: list[object] = []
    for arg in call.args:
        ok, val = _extract_literal_value(arg)
        pos_args.append(val if ok else ast.unparse(arg))
    kw_args: dict[str, object] = {}
    for kw in call.keywords:
        if kw.arg is None:
            continue
        ok, val = _extract_literal_value(kw.value)
        kw_args[kw.arg] = val if ok else ast.unparse(kw.value)
    return json.dumps({"args": pos_args, "kwargs": kw_args}, separators=(",", ":"))


def _unwrap_primary_annotation_expr(node: ast.expr) -> str | None:
    """Extract the primary type expression from Optional/Annotated/Union/forward-ref nodes."""
    if isinstance(node, ast.Constant) and isinstance(node.value, str):
        try:
            parsed = ast.parse(node.value, mode="eval").body
        except SyntaxError:
            return node.value.strip() or None
        return _unwrap_primary_annotation_expr(parsed)

    if isinstance(node, ast.Subscript):
        base_dotted = _dotted_name(node.value)
        base_tail = base_dotted.rsplit(".", 1)[-1] if base_dotted else None
        if base_tail in {"Optional", "Annotated"}:
            slice_node = node.slice
            if isinstance(slice_node, ast.Tuple) and slice_node.elts:
                return _unwrap_primary_annotation_expr(slice_node.elts[0])
            return _unwrap_primary_annotation_expr(slice_node)
        if base_tail == "Union" and isinstance(node.slice, ast.Tuple):
            for elt in node.slice.elts:
                if isinstance(elt, ast.Constant) and elt.value is None:
                    continue
                return _unwrap_primary_annotation_expr(elt)
        return _dotted_name(node.value) or ast.unparse(node)

    if isinstance(node, ast.BinOp) and isinstance(node.op, ast.BitOr):
        left_is_none = isinstance(node.left, ast.Constant) and node.left.value is None
        right_is_none = isinstance(node.right, ast.Constant) and node.right.value is None
        if left_is_none:
            return _unwrap_primary_annotation_expr(node.right)
        if right_is_none:
            return _unwrap_primary_annotation_expr(node.left)
        return _unwrap_primary_annotation_expr(node.left)

    dotted = _dotted_name(node)
    if dotted is not None:
        return dotted
    return ast.unparse(node)


def _extract_all_from_module_body(
    body: list[ast.stmt],
) -> tuple[bool, bool, list[str], list[tuple[int, int]]]:
    """Inspect top-level statements for static or dynamic ``__all__`` definitions."""
    has_explicit = False
    has_dynamic = False
    names: list[str] = []
    dynamic_locs: list[tuple[int, int]] = []

    def _collect_str_elts(value_node: ast.expr) -> list[str] | None:
        if not isinstance(value_node, (ast.List, ast.Tuple, ast.Set)):
            return None
        collected: list[str] = []
        for elt in value_node.elts:
            if isinstance(elt, ast.Constant) and isinstance(elt.value, str):
                collected.append(elt.value)
            else:
                return None
        return collected

    for stmt in body:
        if isinstance(stmt, ast.Assign):
            targets_all = any(isinstance(t, ast.Name) and t.id == "__all__" for t in stmt.targets)
            if targets_all:
                lit = _collect_str_elts(stmt.value)
                if lit is not None:
                    has_explicit = True
                    names.extend(lit)
                else:
                    has_dynamic = True
                    dynamic_locs.append((stmt.lineno, stmt.col_offset + 1))
        elif isinstance(stmt, ast.AnnAssign):
            if isinstance(stmt.target, ast.Name) and stmt.target.id == "__all__" and stmt.value:
                lit = _collect_str_elts(stmt.value)
                if lit is not None:
                    has_explicit = True
                    names.extend(lit)
                else:
                    has_dynamic = True
                    dynamic_locs.append((stmt.lineno, stmt.col_offset + 1))
        elif isinstance(stmt, ast.AugAssign):
            if isinstance(stmt.target, ast.Name) and stmt.target.id == "__all__":
                lit = _collect_str_elts(stmt.value)
                if lit is not None:
                    has_explicit = True
                    names.extend(lit)
                else:
                    has_dynamic = True
                    dynamic_locs.append((stmt.lineno, stmt.col_offset + 1))
        elif isinstance(stmt, ast.Expr) and isinstance(stmt.value, ast.Call):
            func = stmt.value.func
            if (
                isinstance(func, ast.Attribute)
                and isinstance(func.value, ast.Name)
                and func.value.id == "__all__"
                and func.attr in {"append", "extend"}
            ):
                has_dynamic = True
                dynamic_locs.append((stmt.lineno, stmt.col_offset + 1))

    return has_explicit, has_dynamic, names, dynamic_locs


def _resolve_relative_module(
    module_id: str, is_package: bool, level: int, rel_mod: str | None
) -> str:
    if level == 0:
        return rel_mod or ""
    parts = module_id.split(".") if module_id else []
    trim = level - 1 if is_package else level
    if trim <= 0:
        base_parts = parts
    elif trim >= len(parts):
        base_parts = []
    else:
        base_parts = parts[: len(parts) - trim]
    if rel_mod:
        return ".".join([*base_parts, rel_mod]) if base_parts else rel_mod
    return ".".join(base_parts)


def _iter_scope_statements(stmts: Sequence[ast.stmt]) -> Iterator[ast.stmt]:
    """Yield statements belonging to the current lexical scope.

    Descends into compound control-flow blocks (``if``, loops, ``with``, ``try``,
    ``match``) because Python shares enclosing function/class/module scope across
    them, while stopping at nested ``def``/``async def``/``class`` headers.
    """
    for stmt in stmts:
        yield stmt
        if isinstance(stmt, (ast.If, ast.For, ast.AsyncFor, ast.While)):
            yield from _iter_scope_statements(stmt.body)
            yield from _iter_scope_statements(stmt.orelse)
        elif isinstance(stmt, (ast.With, ast.AsyncWith)):
            yield from _iter_scope_statements(stmt.body)
        elif isinstance(stmt, (ast.Try, ast.TryStar)):
            yield from _iter_scope_statements(stmt.body)
            for handler in stmt.handlers:
                yield from _iter_scope_statements(handler.body)
            yield from _iter_scope_statements(stmt.orelse)
            yield from _iter_scope_statements(stmt.finalbody)
        elif isinstance(stmt, ast.Match):
            for case in stmt.cases:
                yield from _iter_scope_statements(case.body)


def _collect_target_names(target: ast.AST, out: set[str]) -> None:
    if isinstance(target, ast.Name):
        out.add(target.id)
    elif isinstance(target, (ast.Tuple, ast.List)):
        for elt in target.elts:
            _collect_target_names(elt, out)
    elif isinstance(target, ast.Starred):
        _collect_target_names(target.value, out)


def _collect_local_bindings(fn_node: ast.FunctionDef | ast.AsyncFunctionDef) -> set[str]:
    """Collect locally bound variable names in a callable (excluding local imports & globals)."""
    locals_set: set[str] = set()
    excluded: set[str] = set()

    args = fn_node.args
    for arg in [*args.posonlyargs, *args.args, *args.kwonlyargs]:
        locals_set.add(arg.arg)
    if args.vararg:
        locals_set.add(args.vararg.arg)
    if args.kwarg:
        locals_set.add(args.kwarg.arg)

    class _LocalCollector(ast.NodeVisitor):
        def visit_FunctionDef(self, node: ast.FunctionDef) -> None:
            if node is fn_node:
                for stmt in node.body:
                    self.visit(stmt)
            else:
                locals_set.add(node.name)

        def visit_AsyncFunctionDef(self, node: ast.AsyncFunctionDef) -> None:
            if node is fn_node:
                for stmt in node.body:
                    self.visit(stmt)
            else:
                locals_set.add(node.name)

        def visit_ClassDef(self, node: ast.ClassDef) -> None:
            locals_set.add(node.name)

        def visit_Global(self, node: ast.Global) -> None:
            excluded.update(node.names)

        def visit_Nonlocal(self, node: ast.Nonlocal) -> None:
            excluded.update(node.names)

        def visit_Import(self, node: ast.Import) -> None:
            for alias in node.names:
                bound = alias.asname or alias.name.split(".", 1)[0]
                excluded.add(bound)

        def visit_ImportFrom(self, node: ast.ImportFrom) -> None:
            for alias in node.names:
                if alias.name != "*":
                    bound = alias.asname or alias.name
                    excluded.add(bound)

        def visit_Assign(self, node: ast.Assign) -> None:
            for target in node.targets:
                _collect_target_names(target, locals_set)
            self.visit(node.value)

        def visit_AugAssign(self, node: ast.AugAssign) -> None:
            _collect_target_names(node.target, locals_set)
            self.visit(node.value)

        def visit_AnnAssign(self, node: ast.AnnAssign) -> None:
            _collect_target_names(node.target, locals_set)
            if node.value:
                self.visit(node.value)

        def visit_NamedExpr(self, node: ast.NamedExpr) -> None:
            _collect_target_names(node.target, locals_set)
            self.visit(node.value)

        def visit_For(self, node: ast.For) -> None:
            _collect_target_names(node.target, locals_set)
            self.generic_visit(node)

        def visit_AsyncFor(self, node: ast.AsyncFor) -> None:
            _collect_target_names(node.target, locals_set)
            self.generic_visit(node)

        def visit_With(self, node: ast.With) -> None:
            for item in node.items:
                if item.optional_vars is not None:
                    _collect_target_names(item.optional_vars, locals_set)
            self.generic_visit(node)

        def visit_AsyncWith(self, node: ast.AsyncWith) -> None:
            for item in node.items:
                if item.optional_vars is not None:
                    _collect_target_names(item.optional_vars, locals_set)
            self.generic_visit(node)

        def visit_ExceptHandler(self, node: ast.ExceptHandler) -> None:
            if node.name:
                locals_set.add(node.name)
            self.generic_visit(node)

        def visit_comprehension(self, node: ast.comprehension) -> None:
            _collect_target_names(node.target, locals_set)
            self.generic_visit(node)

    _LocalCollector().visit(fn_node)
    return locals_set - excluded


@dataclass(slots=True)
class _ScopeFrame:
    symbol_id: str
    qual_prefix: str
    kind: str  # 'module' | 'class' | 'function' | 'async_function' | 'method'
    local_vars: set[str] = field(default_factory=set)
    is_method: bool = False
    is_async: bool = False
    loop_depth: int = 0


class _FactVisitor(ast.NodeVisitor):
    def __init__(
        self,
        module_id: str,
        is_package: bool,
        facts: RawModuleFacts,
        explicit_all_set: set[str],
    ) -> None:
        self.module_id = module_id
        self.is_package = is_package
        self.facts = facts
        self.explicit_all_set = explicit_all_set
        self.scope_stack: list[_ScopeFrame] = [
            _ScopeFrame(symbol_id=module_id, qual_prefix="", kind="module")
        ]
        self.type_checking_depth = 0
        self.typing_module_aliases: set[str] = {"typing"}
        self.type_checking_aliases: set[str] = {"TYPE_CHECKING"}
        self.used_symbol_ids: set[str] = {module_id}
        self._node_symbol_ids: dict[int, str] = {}
        self._symbol_id_counters: dict[str, int] = {}

    def _allocate_unique_symbol_id(self, base_id: str, *, prefer_bare: bool = True) -> str:
        """Reserve and return a unique symbol ID under ``base_id``."""
        if prefer_bare and base_id not in self.used_symbol_ids:
            self.used_symbol_ids.add(base_id)
            return base_id
        idx = max(self._symbol_id_counters.get(base_id, 1) + 1, 2)
        while f"{base_id}#{idx}" in self.used_symbol_ids:
            idx += 1
        self._symbol_id_counters[base_id] = idx
        sym_id = f"{base_id}#{idx}"
        self.used_symbol_ids.add(sym_id)
        return sym_id

    def preassign_symbol_ids(self, tree: ast.Module) -> None:
        """Pre-assign deterministic unique symbol IDs (preferring non-@overload defs)."""

        def _scan_body(
            stmts: list[ast.stmt], qual_prefix: str, in_class: bool, top_level: bool
        ) -> None:
            # First pass in this scope: identify base qualnames that have a non-overload def.
            candidates: list[tuple[ast.AST, str, bool]] = []
            has_non_overload: set[str] = set()

            for stmt in _iter_scope_statements(stmts):
                is_direct_stmt = stmt in stmts
                if isinstance(stmt, (ast.FunctionDef, ast.AsyncFunctionDef)):
                    qname = f"{qual_prefix}.{stmt.name}" if qual_prefix else stmt.name
                    is_ov = any(_is_overload_decorator(d) for d in stmt.decorator_list)
                    candidates.append((stmt, qname, is_ov))
                    if not is_ov:
                        has_non_overload.add(qname)
                elif isinstance(stmt, ast.ClassDef):
                    qname = f"{qual_prefix}.{stmt.name}" if qual_prefix else stmt.name
                    candidates.append((stmt, qname, False))
                    has_non_overload.add(qname)
                elif top_level and is_direct_stmt and isinstance(stmt, ast.Assign):
                    for target in stmt.targets:
                        if isinstance(target, ast.Name):
                            qname = target.id
                            candidates.append((target, qname, False))
                            has_non_overload.add(qname)
                elif top_level and is_direct_stmt and isinstance(stmt, ast.AnnAssign):
                    if isinstance(stmt.target, ast.Name):
                        qname = stmt.target.id
                        candidates.append((stmt.target, qname, False))
                        has_non_overload.add(qname)

            canonical_claimed: set[str] = set()

            for node, qname, is_ov in candidates:
                base_id = f"{self.module_id}:{qname}"
                if (not is_ov or qname not in has_non_overload) and (
                    base_id not in canonical_claimed and base_id not in self.used_symbol_ids
                ):
                    sym_id = self._allocate_unique_symbol_id(base_id, prefer_bare=True)
                    canonical_claimed.add(base_id)
                else:
                    sym_id = self._allocate_unique_symbol_id(base_id, prefer_bare=False)

                self._node_symbol_ids[id(node)] = sym_id

                child_qual = sym_id.split(":", 1)[1]
                if isinstance(node, ast.ClassDef):
                    _scan_body(node.body, child_qual, in_class=True, top_level=False)
                elif isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)):
                    _scan_body(node.body, child_qual, in_class=False, top_level=False)

        _scan_body(tree.body, qual_prefix="", in_class=False, top_level=True)

    @property
    def current_scope(self) -> _ScopeFrame:
        return self.scope_stack[-1]

    def _enclosing_callable_symbol_id(self) -> str | None:
        for frame in reversed(self.scope_stack):
            if frame.kind in {"function", "async_function", "method"}:
                return frame.symbol_id
        return None

    def _enclosing_non_module_symbol_id(self) -> str | None:
        if len(self.scope_stack) > 1:
            return self.scope_stack[-1].symbol_id
        return None

    def _is_local_var(self, root_name: str) -> bool:
        for frame in reversed(self.scope_stack):
            if frame.kind in {"function", "async_function", "method"}:
                if frame.is_method and root_name in {"self", "cls"}:
                    return False
                if root_name in frame.local_vars:
                    return True
        return False

    def _is_type_checking_expr(self, test: ast.expr) -> tuple[bool, bool]:
        """Return (is_tc_guard, inverted) for ``if TYPE_CHECKING:`` / ``if not TYPE_CHECKING:``."""
        inverted = False
        inner = test
        if isinstance(test, ast.UnaryOp) and isinstance(test.op, ast.Not):
            inverted = True
            inner = test.operand

        if isinstance(inner, ast.Name) and inner.id in self.type_checking_aliases:
            return True, inverted
        if (
            isinstance(inner, ast.Attribute)
            and isinstance(inner.value, ast.Name)
            and inner.value.id in self.typing_module_aliases
            and inner.attr == "TYPE_CHECKING"
        ):
            return True, inverted
        return False, False

    def _emit_ref(
        self,
        raw_expr: str,
        ref_kind: str,
        line: int,
        col: int,
        target_expr: str | None = None,
        is_local_root: bool = False,
    ) -> None:
        self.facts.refs.append(
            RawRef(
                from_module_id=self.module_id,
                from_symbol_id=self.current_scope.symbol_id,
                raw_expr=raw_expr,
                ref_kind=ref_kind,
                line=line,
                col=col,
                target_expr=target_expr,
                is_local_root=is_local_root,
            )
        )

    def _visit_annotation(self, ann: ast.expr | None) -> None:
        if ann is None:
            return
        if isinstance(ann, ast.Constant) and isinstance(ann.value, str):
            try:
                parsed = ast.parse(ann.value, mode="eval").body
            except SyntaxError:
                return
            self._visit_annotation_node(parsed, ann.lineno, ann.col_offset + 1)
            return
        self._visit_annotation_node(ann, ann.lineno, ann.col_offset + 1)

    def _visit_annotation_node(self, node: ast.AST, fallback_line: int, fallback_col: int) -> None:
        if isinstance(node, ast.Constant) and isinstance(node.value, str):
            try:
                parsed = ast.parse(node.value, mode="eval").body
                self._visit_annotation_node(parsed, fallback_line, fallback_col)
            except SyntaxError:
                pass
            return

        dotted = _dotted_name(node)
        if dotted is not None:
            root = dotted.split(".", 1)[0]
            if "." not in dotted and root in _IGNORED_BUILTINS:
                return
            line = getattr(node, "lineno", fallback_line)
            col = getattr(node, "col_offset", fallback_col - 1) + 1
            self._emit_ref(
                raw_expr=dotted,
                ref_kind="annotation",
                line=line,
                col=col,
                target_expr=dotted,
                is_local_root=self._is_local_var(root),
            )
            return

        if isinstance(node, ast.Subscript):
            self._visit_annotation_node(node.value, fallback_line, fallback_col)
            self._visit_annotation_node(node.slice, fallback_line, fallback_col)
            return

        for child in ast.iter_child_nodes(node):
            self._visit_annotation_node(child, fallback_line, fallback_col)

    def _record_decorators(self, target_symbol_id: str, decorator_list: list[ast.expr]) -> None:
        for dec in decorator_list:
            expr_str = ast.unparse(dec)
            is_call = isinstance(dec, ast.Call)
            target_node = dec.func if is_call else dec
            dotted = _dotted_name(target_node)
            if dotted is not None:
                parts = dotted.split(".")
                root_name = parts[0]
                attr_name = parts[-1] if len(parts) > 1 else None
            else:
                root_name = expr_str.split(".", 1)[0].split("(", 1)[0]
                attr_name = None
            arg_summary_json = _summarize_decorator_args(dec) if is_call else "{}"
            self.facts.decorators.append(
                RawDecorator(
                    target_symbol_id=target_symbol_id,
                    decorator_expr=expr_str,
                    root_name=root_name,
                    attr_name=attr_name,
                    is_call=is_call,
                    arg_summary_json=arg_summary_json,
                    line=dec.lineno,
                    col=dec.col_offset + 1,
                    target_expr=dotted,
                )
            )
            # Also visit decorator expression to capture references inside decorator calls/names.
            self.visit(dec)

    def _record_parameters(self, symbol_id: str, args: ast.arguments) -> None:
        ordered: list[tuple[str, ast.arg, ast.expr | None]] = []

        positional = [*args.posonlyargs, *args.args]
        pos_defaults: list[ast.expr | None] = [None] * (
            len(positional) - len(args.defaults)
        ) + list(args.defaults)

        for idx, arg_node in enumerate(positional):
            kind = "posonly" if idx < len(args.posonlyargs) else "arg"
            ordered.append((kind, arg_node, pos_defaults[idx]))

        if args.vararg is not None:
            ordered.append(("vararg", args.vararg, None))

        for arg_node, default_node in zip(args.kwonlyargs, args.kw_defaults, strict=True):
            ordered.append(("kwonly", arg_node, default_node))

        if args.kwarg is not None:
            ordered.append(("kwarg", args.kwarg, None))

        for pos, (kind, arg_node, default_node) in enumerate(ordered):
            ann_expr = ast.unparse(arg_node.annotation) if arg_node.annotation is not None else None
            primary_ann = (
                _unwrap_primary_annotation_expr(arg_node.annotation)
                if arg_node.annotation is not None
                else None
            )
            default_expr = ast.unparse(default_node) if default_node is not None else None
            default_call_expr = (
                _dotted_name(default_node.func) if isinstance(default_node, ast.Call) else None
            )

            self.facts.parameters.append(
                RawParameter(
                    symbol_id=symbol_id,
                    name=arg_node.arg,
                    position=pos,
                    kind=kind,
                    annotation_expr=ann_expr,
                    primary_annotation_expr=primary_ann,
                    default_expr=default_expr,
                    default_call_expr=default_call_expr,
                    line=arg_node.lineno,
                    col=arg_node.col_offset + 1,
                )
            )
            self._visit_annotation(arg_node.annotation)
            if default_node is not None:
                self.visit(default_node)

    def _is_top_level_scope(self) -> bool:
        return len(self.scope_stack) == 1

    def _compute_is_exported(self, name: str, visibility: str, top_level: bool) -> bool:
        if not top_level:
            return False
        if self.facts.has_explicit_all:
            return name in self.explicit_all_set
        return visibility == "public" and not _is_dunder(name)

    def visit_If(self, node: ast.If) -> None:
        if self._is_top_level_scope() and _is_main_guard(node.test):
            self.facts.has_main_guard = True

        is_tc, inverted = self._is_type_checking_expr(node.test)
        if not is_tc:
            self.generic_visit(node)
            return

        self.visit(node.test)
        if not inverted:
            self.type_checking_depth += 1
            for stmt in node.body:
                self.visit(stmt)
            self.type_checking_depth -= 1
            for stmt in node.orelse:
                self.visit(stmt)
        else:
            for stmt in node.body:
                self.visit(stmt)
            self.type_checking_depth += 1
            for stmt in node.orelse:
                self.visit(stmt)
            self.type_checking_depth -= 1

    def visit_For(self, node: ast.For) -> None:
        self.visit(node.target)
        self.visit(node.iter)
        self.current_scope.loop_depth += 1
        for stmt in node.body:
            self.visit(stmt)
        for stmt in node.orelse:
            self.visit(stmt)
        self.current_scope.loop_depth -= 1

    def visit_AsyncFor(self, node: ast.AsyncFor) -> None:
        self.visit(node.target)
        self.visit(node.iter)
        self.current_scope.loop_depth += 1
        for stmt in node.body:
            self.visit(stmt)
        for stmt in node.orelse:
            self.visit(stmt)
        self.current_scope.loop_depth -= 1

    def visit_While(self, node: ast.While) -> None:
        self.current_scope.loop_depth += 1
        self.visit(node.test)
        for stmt in node.body:
            self.visit(stmt)
        for stmt in node.orelse:
            self.visit(stmt)
        self.current_scope.loop_depth -= 1

    def visit_Import(self, node: ast.Import) -> None:
        in_sym = self._enclosing_non_module_symbol_id()
        enclosing_fn = self._enclosing_callable_symbol_id()
        is_tc = self.type_checking_depth > 0
        is_lazy = bool(getattr(node, "is_lazy", False)) or enclosing_fn is not None

        for alias in node.names:
            bound = alias.asname or alias.name.split(".", 1)[0]
            if alias.name == "typing":
                self.typing_module_aliases.add(bound)
            self.facts.imports.append(
                RawImport(
                    from_module_id=self.module_id,
                    to_module_id=alias.name,
                    imported_name=None,
                    alias=bound,
                    is_type_checking=is_tc,
                    is_lazy=is_lazy,
                    in_symbol_id=in_sym,
                    line=node.lineno,
                    col=node.col_offset + 1,
                    is_redundant_alias=(alias.asname is not None and alias.asname == alias.name),
                )
            )

    def visit_ImportFrom(self, node: ast.ImportFrom) -> None:
        in_sym = self._enclosing_non_module_symbol_id()
        enclosing_fn = self._enclosing_callable_symbol_id()
        is_tc = self.type_checking_depth > 0
        is_lazy = bool(getattr(node, "is_lazy", False)) or enclosing_fn is not None
        target_mod = _resolve_relative_module(
            self.module_id, self.is_package, node.level, node.module
        )

        for alias in node.names:
            if alias.name == "*":
                self.facts.imports.append(
                    RawImport(
                        from_module_id=self.module_id,
                        to_module_id=target_mod,
                        imported_name="*",
                        alias="*",
                        is_type_checking=is_tc,
                        is_lazy=is_lazy,
                        in_symbol_id=in_sym,
                        line=node.lineno,
                        col=node.col_offset + 1,
                    )
                )
                self.facts.dynamic_escapes.append(
                    RawDynamicEscape(
                        module_id=self.module_id,
                        symbol_id=in_sym,
                        kind="wildcard_import",
                        target_hint=target_mod or None,
                        line=node.lineno,
                        col=node.col_offset + 1,
                    )
                )
                continue

            bound = alias.asname or alias.name
            if target_mod == "typing" and alias.name == "TYPE_CHECKING":
                self.type_checking_aliases.add(bound)

            self.facts.imports.append(
                RawImport(
                    from_module_id=self.module_id,
                    to_module_id=target_mod,
                    imported_name=alias.name,
                    alias=bound,
                    is_type_checking=is_tc,
                    is_lazy=is_lazy,
                    in_symbol_id=in_sym,
                    line=node.lineno,
                    col=node.col_offset + 1,
                    is_redundant_alias=(alias.asname is not None and alias.asname == alias.name),
                )
            )

    def visit_ClassDef(self, node: ast.ClassDef) -> None:
        parent = self.current_scope
        top_level = self._is_top_level_scope()
        qual = f"{parent.qual_prefix}.{node.name}" if parent.qual_prefix else node.name
        sym_id = self._node_symbol_ids.get(id(node))
        if sym_id is None:
            sym_id = self._allocate_unique_symbol_id(f"{self.module_id}:{qual}")
        vis = _visibility(node.name)

        self.facts.symbols.append(
            RawSymbol(
                id=sym_id,
                module_id=self.module_id,
                parent_symbol_id=parent.symbol_id,
                name=node.name,
                kind="class",
                visibility=vis,
                is_exported=self._compute_is_exported(node.name, vis, top_level),
                line=node.lineno,
                col=node.col_offset + 1,
                end_line=node.end_lineno or node.lineno,
                end_col=(node.end_col_offset or node.col_offset) + 1,
                is_top_level=top_level,
            )
        )

        self._record_decorators(sym_id, node.decorator_list)
        for pos, base in enumerate(node.bases):
            self.facts.inherits.append(
                RawInherit(
                    class_symbol_id=sym_id,
                    base_expr=ast.unparse(base),
                    position=pos,
                    line=base.lineno,
                    col=base.col_offset + 1,
                )
            )
            self.visit(base)
        for kw in node.keywords:
            self.visit(kw.value)

        self.scope_stack.append(_ScopeFrame(symbol_id=sym_id, qual_prefix=qual, kind="class"))
        for stmt in node.body:
            self.visit(stmt)
        self.scope_stack.pop()

    def _visit_function(self, node: ast.FunctionDef | ast.AsyncFunctionDef, is_async: bool) -> None:
        parent = self.current_scope
        top_level = self._is_top_level_scope()
        is_method = parent.kind == "class"
        kind = "method" if is_method else ("async_function" if is_async else "function")
        qual = f"{parent.qual_prefix}.{node.name}" if parent.qual_prefix else node.name
        sym_id = self._node_symbol_ids.get(id(node))
        if sym_id is None:
            sym_id = self._allocate_unique_symbol_id(f"{self.module_id}:{qual}")
        vis = _visibility(node.name)

        ret_ann_expr = ast.unparse(node.returns) if node.returns is not None else None
        self.facts.symbols.append(
            RawSymbol(
                id=sym_id,
                module_id=self.module_id,
                parent_symbol_id=parent.symbol_id,
                name=node.name,
                kind=kind,
                visibility=vis,
                is_exported=self._compute_is_exported(node.name, vis, top_level),
                line=node.lineno,
                col=node.col_offset + 1,
                end_line=node.end_lineno or node.lineno,
                end_col=(node.end_col_offset or node.col_offset) + 1,
                is_top_level=top_level,
                is_async=is_async,
                return_annotation_expr=ret_ann_expr,
            )
        )

        # Record decorators/signature refs under sym_id (without local shadowing from own params)
        self.scope_stack.append(
            _ScopeFrame(
                symbol_id=sym_id,
                qual_prefix=qual,
                kind=kind,
                local_vars=set(),
                is_method=is_method,
                is_async=is_async,
                loop_depth=0,
            )
        )
        self._record_decorators(sym_id, node.decorator_list)
        self._record_parameters(sym_id, node.args)
        self._visit_annotation(node.returns)

        self.current_scope.local_vars = _collect_local_bindings(node)
        for stmt in node.body:
            self.visit(stmt)
        self.scope_stack.pop()

    def visit_FunctionDef(self, node: ast.FunctionDef) -> None:
        self._visit_function(node, is_async=False)

    def visit_AsyncFunctionDef(self, node: ast.AsyncFunctionDef) -> None:
        self._visit_function(node, is_async=True)

    def visit_Assign(self, node: ast.Assign) -> None:
        if self._is_top_level_scope():
            for target in node.targets:
                if isinstance(target, ast.Name) and id(target) in self._node_symbol_ids:
                    sym_id = self._node_symbol_ids[id(target)]
                    vis = _visibility(target.id)
                    self.facts.symbols.append(
                        RawSymbol(
                            id=sym_id,
                            module_id=self.module_id,
                            parent_symbol_id=self.module_id,
                            name=target.id,
                            kind="variable",
                            visibility=vis,
                            is_exported=self._compute_is_exported(target.id, vis, True),
                            line=target.lineno,
                            col=target.col_offset + 1,
                            end_line=node.end_lineno or target.lineno,
                            end_col=(node.end_col_offset or node.col_offset) + 1,
                            is_top_level=True,
                        )
                    )
        self.visit(node.value)
        for target in node.targets:
            if not isinstance(target, ast.Name):
                self.visit(target)

    def visit_AnnAssign(self, node: ast.AnnAssign) -> None:
        if self._is_top_level_scope() and isinstance(node.target, ast.Name):
            if id(node.target) in self._node_symbol_ids:
                sym_id = self._node_symbol_ids[id(node.target)]
                vis = _visibility(node.target.id)
                self.facts.symbols.append(
                    RawSymbol(
                        id=sym_id,
                        module_id=self.module_id,
                        parent_symbol_id=self.module_id,
                        name=node.target.id,
                        kind="variable",
                        visibility=vis,
                        is_exported=self._compute_is_exported(node.target.id, vis, True),
                        line=node.target.lineno,
                        col=node.target.col_offset + 1,
                        end_line=node.end_lineno or node.target.lineno,
                        end_col=(node.end_col_offset or node.target.col_offset) + 1,
                        is_top_level=True,
                    )
                )
        self._visit_annotation(node.annotation)
        if node.value is not None:
            self.visit(node.value)
        if not isinstance(node.target, ast.Name):
            self.visit(node.target)

    def _check_dynamic_call(self, node: ast.Call) -> None:
        sym_id = self._enclosing_non_module_symbol_id()
        dotted = _dotted_name(node.func)
        if dotted is None:
            return
        if dotted == "getattr":
            hint = (
                node.args[1].value
                if len(node.args) >= 2
                and isinstance(node.args[1], ast.Constant)
                and isinstance(node.args[1].value, str)
                else None
            )
            self.facts.dynamic_escapes.append(
                RawDynamicEscape(
                    module_id=self.module_id,
                    symbol_id=sym_id,
                    kind="getattr",
                    target_hint=hint,
                    line=node.lineno,
                    col=node.col_offset + 1,
                )
            )
        elif dotted in {"importlib.import_module", "__import__"}:
            hint = (
                node.args[0].value
                if node.args
                and isinstance(node.args[0], ast.Constant)
                and isinstance(node.args[0].value, str)
                else None
            )
            self.facts.dynamic_escapes.append(
                RawDynamicEscape(
                    module_id=self.module_id,
                    symbol_id=sym_id,
                    kind="importlib",
                    target_hint=hint,
                    line=node.lineno,
                    col=node.col_offset + 1,
                )
            )
        elif dotted in {"globals", "locals"}:
            self.facts.dynamic_escapes.append(
                RawDynamicEscape(
                    module_id=self.module_id,
                    symbol_id=sym_id,
                    kind="globals_locals",
                    target_hint=None,
                    line=node.lineno,
                    col=node.col_offset + 1,
                )
            )
        elif dotted in {"exec", "eval"}:
            self.facts.dynamic_escapes.append(
                RawDynamicEscape(
                    module_id=self.module_id,
                    symbol_id=sym_id,
                    kind="exec_eval",
                    target_hint=None,
                    line=node.lineno,
                    col=node.col_offset + 1,
                )
            )

    def visit_Call(self, node: ast.Call) -> None:
        self._check_dynamic_call(node)
        dotted = _dotted_name(node.func)
        if dotted is not None:
            root = dotted.split(".", 1)[0]
            raw_call_expr = dotted
            is_local_root = self._is_local_var(root)
            self._emit_ref(
                raw_expr=dotted,
                ref_kind="call",
                line=node.lineno,
                col=node.col_offset + 1,
                target_expr=dotted,
                is_local_root=is_local_root,
            )
        else:
            raw_call_expr = ast.unparse(node.func)
            is_local_root = False
            self._emit_ref(
                raw_expr=raw_call_expr,
                ref_kind="call",
                line=node.lineno,
                col=node.col_offset + 1,
                target_expr=None,
                is_local_root=False,
            )
            self.visit(node.func)

        pos_args = [_classify_arg_expr(arg) for arg in node.args]
        kwargs: dict[str, object] = {}
        for kw in node.keywords:
            if kw.arg is not None:
                kwargs[kw.arg] = _classify_arg_expr(kw.value)
        self.facts.call_sites.append(
            RawCallSite(
                from_module_id=self.module_id,
                from_symbol_id=self.current_scope.symbol_id,
                raw_expr=raw_call_expr,
                arg_count=len(node.args) + len(node.keywords),
                pos_args_json=json.dumps(pos_args, separators=(",", ":")),
                kwargs_json=json.dumps(kwargs, separators=(",", ":")),
                in_loop=self.current_scope.loop_depth > 0,
                in_async=self.current_scope.is_async,
                line=node.lineno,
                col=node.col_offset + 1,
                target_expr=dotted,
                is_local_root=is_local_root,
            )
        )

        for arg in node.args:
            self.visit(arg)
        for kw in node.keywords:
            self.visit(kw.value)

    def visit_Attribute(self, node: ast.Attribute) -> None:
        if not isinstance(node.ctx, ast.Load):
            self.visit(node.value)
            return
        dotted = _dotted_name(node)
        if dotted is not None:
            root = dotted.split(".", 1)[0]
            self._emit_ref(
                raw_expr=dotted,
                ref_kind="attribute",
                line=node.lineno,
                col=node.col_offset + 1,
                target_expr=dotted,
                is_local_root=self._is_local_var(root),
            )
            return
        self.visit(node.value)

    def visit_Name(self, node: ast.Name) -> None:
        if not isinstance(node.ctx, ast.Load):
            return
        if self._is_local_var(node.id):
            return
        if node.id in _IGNORED_BUILTINS:
            return
        self._emit_ref(
            raw_expr=node.id,
            ref_kind="load",
            line=node.lineno,
            col=node.col_offset + 1,
            target_expr=node.id,
            is_local_root=False,
        )


def extract_file_facts(
    file_path: str,
    source: str,
    module_id: str,
    is_package: bool,
    content_hash: str,
) -> RawModuleFacts:
    """Parse ``source`` and extract Pass 1 per-file facts."""
    tree = ast.parse(source, filename=file_path)
    has_explicit_all, has_dynamic_all, explicit_all_names, dynamic_all_locs = (
        _extract_all_from_module_body(tree.body)
    )
    lines = source.splitlines()
    end_line = max(len(lines), 1)
    end_col = (len(lines[-1]) + 1) if lines else 1

    facts = RawModuleFacts(
        module_id=module_id,
        file_path=file_path,
        is_package=is_package,
        content_hash=content_hash,
        has_explicit_all=has_explicit_all,
        has_dynamic_all=has_dynamic_all,
        explicit_all_names=explicit_all_names,
    )

    facts.symbols.append(
        RawSymbol(
            id=module_id,
            module_id=module_id,
            parent_symbol_id=None,
            name=module_id.rsplit(".", 1)[-1],
            kind="module",
            visibility=_visibility(module_id.rsplit(".", 1)[-1]),
            is_exported=False,
            line=1,
            col=1,
            end_line=end_line,
            end_col=end_col,
            is_top_level=False,
        )
    )

    for dyn_line, dyn_col in dynamic_all_locs:
        facts.dynamic_escapes.append(
            RawDynamicEscape(
                module_id=module_id,
                symbol_id=None,
                kind="dynamic_all",
                target_hint="__all__",
                line=dyn_line,
                col=dyn_col,
            )
        )

    visitor = _FactVisitor(
        module_id=module_id,
        is_package=is_package,
        facts=facts,
        explicit_all_set=set(explicit_all_names),
    )
    visitor.preassign_symbol_ids(tree)
    for stmt in tree.body:
        visitor.visit(stmt)

    return facts
