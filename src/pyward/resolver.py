"""Pass 2: Whole-workspace cross-file symbol linker."""

from __future__ import annotations

from collections import deque
from collections.abc import Sequence
from dataclasses import dataclass

from pyward.models import (
    RawDynamicEscape,
    RawImport,
    RawModuleFacts,
    RawSymbol,
    ResolvedCallSite,
    ResolvedDecorator,
    ResolvedImport,
    ResolvedInherit,
    ResolvedParameter,
    ResolvedReexport,
    ResolvedRef,
    ResolvedWorkspace,
)


@dataclass(frozen=True, slots=True)
class _Binding:
    to_module_id: str
    imported_name: str | None
    is_internal: bool
    is_bare_module_prefix: bool  # True for `import pkg.sub` without `as` (binds `pkg`)


def _format_external_symbol(module_id: str, member: str | None) -> str:
    if member:
        return f"{module_id}:{member}"
    return module_id


def resolve_workspace(raw_modules: Sequence[RawModuleFacts]) -> ResolvedWorkspace:
    """Link per-file raw facts across the entire workspace."""
    module_map: dict[str, RawModuleFacts] = {m.module_id: m for m in raw_modules}
    internal_module_ids: set[str] = set(module_map.keys())
    internal_prefixes: set[str] = set()
    for mid in internal_module_ids:
        parts = mid.split(".")
        for i in range(1, len(parts)):
            internal_prefixes.add(".".join(parts[:i]))

    # Canonical symbol lookups
    symbol_by_id: dict[str, RawSymbol] = {}
    # module_id -> {symbol_name -> symbol_id} (top-level definitions)
    module_defs: dict[str, dict[str, str]] = {mid: {} for mid in internal_module_ids}
    # class_symbol_id -> {member_name -> member_symbol_id}
    class_members: dict[str, dict[str, str]] = {}

    all_symbols: list[RawSymbol] = []
    all_dynamic_escapes: list[RawDynamicEscape] = []

    for mod in raw_modules:
        all_dynamic_escapes.extend(mod.dynamic_escapes)
        for sym in mod.symbols:
            symbol_by_id[sym.id] = sym
            all_symbols.append(sym)
            if sym.is_top_level:
                # Prefer canonical unsuffixed ID over `#2`, `#3` duplicates.
                existing = module_defs[mod.module_id].get(sym.name)
                if existing is None or ("#" in existing and "#" not in sym.id):
                    module_defs[mod.module_id][sym.name] = sym.id

    for sym in all_symbols:
        if sym.parent_symbol_id and sym.parent_symbol_id in symbol_by_id:
            parent_sym = symbol_by_id[sym.parent_symbol_id]
            if parent_sym.kind == "class":
                members = class_members.setdefault(parent_sym.id, {})
                existing = members.get(sym.name)
                if existing is None or ("#" in existing and "#" not in sym.id):
                    members[sym.name] = sym.id

    # Build module-level and scope-level import binding tables
    # module_bindings[mod_id][alias] -> _Binding
    module_bindings: dict[str, dict[str, _Binding]] = {mid: {} for mid in internal_module_ids}
    # scope_bindings[scope_symbol_id][alias] -> _Binding
    scope_bindings: dict[str, dict[str, _Binding]] = {}

    def _make_binding(imp: RawImport) -> _Binding:
        if imp.imported_name is None:
            # `import a.b` binds `a` unless `as` was used
            is_bare_prefix = (
                imp.alias == imp.to_module_id.split(".", 1)[0] and "." in imp.to_module_id
            )
            bound_mod = imp.alias if is_bare_prefix else imp.to_module_id
            return _Binding(
                to_module_id=bound_mod,
                imported_name=None,
                is_internal=bound_mod in internal_module_ids,
                is_bare_module_prefix=is_bare_prefix,
            )
        return _Binding(
            to_module_id=imp.to_module_id,
            imported_name=imp.imported_name,
            is_internal=imp.to_module_id in internal_module_ids,
            is_bare_module_prefix=False,
        )

    for mod in raw_modules:
        for imp in mod.imports:
            if imp.alias == "*":
                continue
            binding = _make_binding(imp)
            if imp.in_symbol_id is None:
                # Prefer runtime imports over TYPE_CHECKING when both exist for same alias
                prev = module_bindings[mod.module_id].get(imp.alias)
                if prev is None or not imp.is_type_checking:
                    module_bindings[mod.module_id][imp.alias] = binding
            else:
                scope_map = scope_bindings.setdefault(imp.in_symbol_id, {})
                scope_map[imp.alias] = binding

    def resolve_member(
        mod_id: str,
        member_name: str,
        visiting: frozenset[tuple[str, str]] = frozenset(),
    ) -> tuple[str | None, bool]:
        """Resolve ``mod_id.member_name`` transitively across modules and re-exports."""
        if (mod_id, member_name) in visiting:
            return None, mod_id in internal_module_ids
        next_visiting = visiting | {(mod_id, member_name)}

        # 1. Direct definition inside `mod_id` takes precedence over same-named submodules
        if mod_id in internal_module_ids:
            direct = module_defs[mod_id].get(member_name)
            if direct is not None:
                return direct, True

        # 2. Submodule check (works even if parent is a PEP 420 namespace package)
        sub_mod = f"{mod_id}.{member_name}" if mod_id else member_name
        if sub_mod in internal_module_ids:
            return sub_mod, True

        if mod_id not in internal_module_ids:
            return _format_external_symbol(mod_id, member_name), False

        # 3. Module-level import / re-export inside `mod_id`
        binding = module_bindings[mod_id].get(member_name)
        if binding is not None:
            if binding.imported_name is None:
                return binding.to_module_id, binding.to_module_id in internal_module_ids
            return resolve_member(binding.to_module_id, binding.imported_name, next_visiting)

        return None, True

    # Resolve imports and reexports
    resolved_imports: list[ResolvedImport] = []
    resolved_reexports: list[ResolvedReexport] = []

    for mod in raw_modules:
        explicit_all_set = set(mod.explicit_all_names)
        for imp in mod.imports:
            is_internal = imp.to_module_id in internal_module_ids
            resolved_to_module_id = imp.to_module_id
            resolved_imported_name = imp.imported_name
            target_sym_id: str | None = None

            if imp.imported_name == "*":
                target_sym_id = imp.to_module_id if is_internal else imp.to_module_id
            elif imp.imported_name is None:
                target_sym_id = imp.to_module_id
            else:
                resolved_target, target_is_internal = resolve_member(
                    imp.to_module_id, imp.imported_name
                )
                target_sym_id = resolved_target
                if target_is_internal:
                    is_internal = True
                if resolved_target is not None and resolved_target in internal_module_ids:
                    sub_mod = (
                        f"{imp.to_module_id}.{imp.imported_name}"
                        if imp.to_module_id
                        else imp.imported_name
                    )
                    if resolved_target == sub_mod:
                        resolved_to_module_id = sub_mod
                        resolved_imported_name = None

            resolved_imports.append(
                ResolvedImport(
                    from_module_id=imp.from_module_id,
                    to_module_id=resolved_to_module_id,
                    imported_name=resolved_imported_name,
                    alias=imp.alias,
                    target_symbol_id=target_sym_id,
                    is_internal=is_internal,
                    is_type_checking=imp.is_type_checking,
                    is_lazy=imp.is_lazy,
                    in_symbol_id=imp.in_symbol_id,
                    line=imp.line,
                    col=imp.col,
                )
            )

            is_reexport_candidate = (
                imp.in_symbol_id is None
                and not imp.is_type_checking
                and imp.imported_name is not None
                and imp.imported_name != "*"
                and target_sym_id is not None
                and (
                    mod.is_package
                    or imp.alias in explicit_all_set
                    or imp.is_redundant_alias
                )
            )
            if is_reexport_candidate and target_sym_id is not None:
                resolved_reexports.append(
                    ResolvedReexport(
                        exporting_module_id=mod.module_id,
                        exported_name=imp.alias,
                        target_symbol_id=target_sym_id,
                        is_in_all=imp.alias in explicit_all_set,
                        line=imp.line,
                        col=imp.col,
                    )
                )

    # Resolve class inheritance edges first so method lookup can traverse base classes
    class_bases: dict[str, list[str]] = {}
    resolved_inherits: list[ResolvedInherit] = []

    def _resolve_root(
        module_id: str,
        scope_symbol_id: str,
        root_name: str,
    ) -> tuple[str | None, bool, str]:
        """Resolve leftmost identifier in ``scope_symbol_id`` of ``module_id``.

        Returns ``(target_id, is_internal, kind)`` where kind is one of:
        ``'module'``, ``'symbol'``, ``'external_module'``, ``'external_symbol'``, ``'unresolved'``.
        """
        # 1. Enclosing function/method-local imports (walk up nested scopes)
        cur_scope: str | None = scope_symbol_id
        while cur_scope and cur_scope != module_id:
            local_imp = scope_bindings.get(cur_scope, {}).get(root_name)
            if local_imp is not None:
                if local_imp.imported_name is None:
                    kind = (
                        "module"
                        if (local_imp.is_internal or local_imp.to_module_id in internal_prefixes)
                        else "external_module"
                    )
                    return local_imp.to_module_id, local_imp.is_internal, kind
                target, target_internal = resolve_member(
                    local_imp.to_module_id, local_imp.imported_name
                )
                if target is not None:
                    if target in internal_module_ids:
                        return target, True, "module"
                    return (
                        target,
                        target_internal,
                        "symbol" if target_internal else "external_symbol",
                    )
            parent_sym = symbol_by_id.get(cur_scope)
            cur_scope = parent_sym.parent_symbol_id if parent_sym else None

        # 2. Module-level definition in the current module
        mod_def = module_defs[module_id].get(root_name)
        if mod_def is not None:
            return mod_def, True, "symbol"

        # 3. Module-level import in the current module
        mod_imp = module_bindings[module_id].get(root_name)
        if mod_imp is not None:
            if mod_imp.imported_name is None:
                kind = (
                    "module"
                    if (mod_imp.is_internal or mod_imp.to_module_id in internal_prefixes)
                    else "external_module"
                )
                return mod_imp.to_module_id, mod_imp.is_internal, kind
            target, target_internal = resolve_member(
                mod_imp.to_module_id, mod_imp.imported_name
            )
            if target is not None:
                if target in internal_module_ids:
                    return target, True, "module"
                return (
                    target,
                    target_internal,
                    "symbol" if target_internal else "external_symbol",
                )

        return None, False, "unresolved"

    def _resolve_class_member(class_sym_id: str, attr: str) -> str | None:
        visited: set[str] = set()
        queue: deque[str] = deque([class_sym_id])
        while queue:
            cur = queue.popleft()
            if cur in visited:
                continue
            visited.add(cur)
            member = class_members.get(cur, {}).get(attr)
            if member is not None:
                return member
            for base_id in class_bases.get(cur, []):
                if base_id not in visited:
                    queue.append(base_id)
        return None

    def _resolve_dotted(
        module_id: str,
        scope_symbol_id: str,
        dotted_expr: str | None,
        is_local_root: bool = False,
    ) -> tuple[str | None, str]:
        if not dotted_expr:
            return None, "dynamic" if is_local_root else "unresolved"

        parts = dotted_expr.split(".")
        root = parts[0]

        # Handle self.<member> / cls.<member> inside a method
        scope_sym = symbol_by_id.get(scope_symbol_id)
        if (
            root in {"self", "cls"}
            and len(parts) >= 2
            and scope_sym is not None
            and scope_sym.kind == "method"
            and scope_sym.parent_symbol_id is not None
        ):
            member = _resolve_class_member(scope_sym.parent_symbol_id, parts[1])
            if member is not None:
                if len(parts) == 2:
                    return member, "resolved"
                cur = member
                for attr in parts[2:]:
                    cur_sym = symbol_by_id.get(cur)
                    if cur_sym is not None and cur_sym.kind == "class":
                        nxt = _resolve_class_member(cur, attr)
                        if nxt is not None:
                            cur = nxt
                            continue
                    return None, "unresolved"
                return cur, "resolved"
            return None, "dynamic"

        if is_local_root:
            return None, "dynamic"

        cur_id, is_internal, kind = _resolve_root(module_id, scope_symbol_id, root)
        if kind == "unresolved" or cur_id is None:
            return None, "unresolved"

        if len(parts) == 1:
            return cur_id, "resolved" if is_internal else "external"

        for idx, attr in enumerate(parts[1:], start=1):
            if kind == "module":
                sub_candidate = f"{cur_id}.{attr}"
                if cur_id not in internal_module_ids and sub_candidate in internal_prefixes:
                    cur_id = sub_candidate
                    is_internal = False
                    kind = "module"
                    continue
                nxt, nxt_internal = resolve_member(cur_id, attr)
                if nxt is None:
                    return None, "unresolved"
                cur_id = nxt
                is_internal = nxt_internal
                if nxt in internal_module_ids:
                    kind = "module"
                elif nxt_internal:
                    kind = "symbol"
                else:
                    kind = "external_symbol"
            elif kind == "external_module":
                # Check if `cur_id.attr` is actually an internal submodule when bare `import pkg`
                sub_candidate = f"{cur_id}.{attr}"
                if sub_candidate in internal_module_ids:
                    cur_id = sub_candidate
                    is_internal = True
                    kind = "module"
                elif ":" not in cur_id and idx == 1:
                    # Wait until deeper attribute or format as external module:attr
                    remaining = ".".join(parts[idx:])
                    return _format_external_symbol(cur_id, remaining), "external"
                else:
                    remaining = ".".join(parts[idx:])
                    return _format_external_symbol(cur_id, remaining), "external"
            elif kind == "external_symbol":
                return f"{cur_id}.{'.'.join(parts[idx:])}", "external"
            elif kind == "symbol":
                cur_sym = symbol_by_id.get(cur_id)
                if cur_sym is not None and cur_sym.kind == "class":
                    nxt = _resolve_class_member(cur_id, attr)
                    if nxt is not None:
                        cur_id = nxt
                        continue
                return None, "unresolved"

        return cur_id, "resolved" if is_internal else "external"

    # Pass 2a: resolve inherits
    for mod in raw_modules:
        for inh in mod.inherits:
            # Base expressions on ClassDef are evaluated in the class's parent scope
            class_sym = symbol_by_id.get(inh.class_symbol_id)
            eval_scope = (
                class_sym.parent_symbol_id
                if class_sym and class_sym.parent_symbol_id
                else mod.module_id
            )
            base_id, status = _resolve_dotted(mod.module_id, eval_scope, inh.base_expr)
            if status in {"resolved", "external"} and base_id is not None:
                if status == "resolved":
                    class_bases.setdefault(inh.class_symbol_id, []).append(base_id)
            else:
                base_id = None
            resolved_inherits.append(
                ResolvedInherit(
                    class_symbol_id=inh.class_symbol_id,
                    base_expr=inh.base_expr,
                    base_symbol_id=base_id,
                    position=inh.position,
                    line=inh.line,
                    col=inh.col,
                )
            )

    # Pass 2b: resolve decorators, parameters, and refs
    resolved_decorators: list[ResolvedDecorator] = []
    resolved_parameters: list[ResolvedParameter] = []
    resolved_refs: list[ResolvedRef] = []
    resolved_call_sites: list[ResolvedCallSite] = []

    for mod in raw_modules:
        for dec in mod.decorators:
            target_sym = symbol_by_id.get(dec.target_symbol_id)
            eval_scope = (
                target_sym.parent_symbol_id
                if target_sym and target_sym.parent_symbol_id
                else mod.module_id
            )
            dec_id, status = _resolve_dotted(mod.module_id, eval_scope, dec.target_expr)
            resolved_decorators.append(
                ResolvedDecorator(
                    target_symbol_id=dec.target_symbol_id,
                    decorator_expr=dec.decorator_expr,
                    resolved_symbol_id=dec_id if status in {"resolved", "external"} else None,
                    root_name=dec.root_name,
                    attr_name=dec.attr_name,
                    is_call=dec.is_call,
                    arg_summary_json=dec.arg_summary_json,
                    line=dec.line,
                    col=dec.col,
                )
            )

        for param in mod.parameters:
            fn_sym = symbol_by_id.get(param.symbol_id)
            eval_scope = (
                fn_sym.parent_symbol_id
                if fn_sym and fn_sym.parent_symbol_id
                else mod.module_id
            )
            ann_id, ann_status = _resolve_dotted(
                mod.module_id, eval_scope, param.primary_annotation_expr
            )
            def_call_id, def_status = _resolve_dotted(
                mod.module_id, eval_scope, param.default_call_expr
            )
            resolved_parameters.append(
                ResolvedParameter(
                    symbol_id=param.symbol_id,
                    name=param.name,
                    position=param.position,
                    kind=param.kind,
                    annotation_expr=param.annotation_expr,
                    annotation_symbol_id=ann_id if ann_status in {"resolved", "external"} else None,
                    default_expr=param.default_expr,
                    default_call_symbol_id=(
                        def_call_id if def_status in {"resolved", "external"} else None
                    ),
                    line=param.line,
                    col=param.col,
                )
            )

        for ref in mod.refs:
            target_id, status = _resolve_dotted(
                mod.module_id,
                ref.from_symbol_id,
                ref.target_expr,
                is_local_root=ref.is_local_root,
            )
            resolved_refs.append(
                ResolvedRef(
                    from_module_id=ref.from_module_id,
                    from_symbol_id=ref.from_symbol_id,
                    to_symbol_id=target_id,
                    raw_expr=ref.raw_expr,
                    ref_kind=ref.ref_kind,
                    resolution_status=status,
                    line=ref.line,
                    col=ref.col,
                )
            )

        for cs in mod.call_sites:
            target_id, _ = _resolve_dotted(
                mod.module_id,
                cs.from_symbol_id,
                cs.target_expr,
                is_local_root=cs.is_local_root,
            )
            resolved_call_sites.append(
                ResolvedCallSite(
                    from_module_id=cs.from_module_id,
                    from_symbol_id=cs.from_symbol_id,
                    to_symbol_id=target_id,
                    raw_expr=cs.raw_expr,
                    arg_count=cs.arg_count,
                    pos_args_json=cs.pos_args_json,
                    kwargs_json=cs.kwargs_json,
                    in_loop=cs.in_loop,
                    in_async=cs.in_async,
                    line=cs.line,
                    col=cs.col,
                )
            )

    return ResolvedWorkspace(
        modules=list(raw_modules),
        symbols=all_symbols,
        imports=resolved_imports,
        reexports=resolved_reexports,
        inherits=resolved_inherits,
        decorators=resolved_decorators,
        parameters=resolved_parameters,
        refs=resolved_refs,
        call_sites=resolved_call_sites,
        dynamic_escapes=all_dynamic_escapes,
    )
