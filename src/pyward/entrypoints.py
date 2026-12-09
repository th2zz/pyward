"""Framework and project entry-point packs populating the ``entrypoints`` table."""

from __future__ import annotations

import json
import tomllib
from collections import deque
from collections.abc import Sequence
from pathlib import Path

from pyward.store import FactStore

BUILTIN_PACKS: tuple[str, ...] = (
    "fastapi",
    "pytest",
    "pydantic",
    "cli-main",
    "pyproject-scripts",
)

_FASTAPI_DECORATOR_ATTRS = frozenset(
    {
        "get",
        "post",
        "put",
        "delete",
        "patch",
        "options",
        "head",
        "websocket",
        "api_route",
        "route",
        "on_event",
        "middleware",
        "exception_handler",
    }
)
_PYDANTIC_VALIDATOR_NAMES = frozenset(
    {
        "field_validator",
        "model_validator",
        "validator",
        "root_validator",
        "computed_field",
        "field_serializer",
        "model_serializer",
    }
)
_CLI_DECORATOR_ATTRS = frozenset({"command", "callback", "group"})


def populate_entrypoints(
    store: FactStore,
    root: Path,
    packs: Sequence[str] | None = None,
) -> int:
    """Detect framework and project entry points and populate ``entrypoints``."""
    requested = list(packs) if packs is not None else list(BUILTIN_PACKS)
    if not requested:
        return 0
    requested_set = set(requested)

    _, mod_rows = store.query("SELECT id, has_main_guard FROM modules;")
    main_guard_mods = {str(r[0]) for r in mod_rows if bool(r[1])}

    _, sym_rows = store.query("SELECT id, module_id, parent_symbol_id, name, kind FROM symbols;")
    symbols: dict[str, tuple[str, str | None, str, str]] = {}
    children_by_parent: dict[str, list[str]] = {}
    for sid, mid, pid, name, kind in sym_rows:
        s_id = str(sid)
        p_id = str(pid) if pid is not None else None
        symbols[s_id] = (str(mid), p_id, str(name), str(kind))
        if p_id is not None:
            children_by_parent.setdefault(p_id, []).append(s_id)

    _, dec_rows = store.query(
        "SELECT target_symbol_id, root_name, attr_name FROM decorators;"
    )
    decs_by_sym: dict[str, list[tuple[str, str | None]]] = {}
    for target_id, root_name, attr_name in dec_rows:
        decs_by_sym.setdefault(str(target_id), []).append(
            (str(root_name), str(attr_name) if attr_name is not None else None)
        )

    _, inh_rows = store.query("SELECT class_symbol_id, base_expr, base_symbol_id FROM inherits;")
    bases_by_class: dict[str, list[tuple[str, str | None]]] = {}
    subclasses_by_base: dict[str, list[str]] = {}
    for cls_id, base_expr, base_sym in inh_rows:
        c_id = str(cls_id)
        b_expr = str(base_expr)
        b_sym = str(base_sym) if base_sym is not None else None
        bases_by_class.setdefault(c_id, []).append((b_expr, b_sym))
        if b_sym is not None:
            subclasses_by_base.setdefault(b_sym, []).append(c_id)

    _, param_rows = store.query(
        "SELECT symbol_id, default_call_symbol_id, default_expr, line FROM parameters;"
    )
    _, ref_rows = store.query(
        "SELECT from_symbol_id, to_symbol_id, ref_kind, line "
        "FROM refs WHERE to_symbol_id IS NOT NULL;"
    )
    _, cs_rows = store.query(
        "SELECT from_module_id, from_symbol_id, to_symbol_id, raw_expr, kwargs_json, line "
        "FROM call_sites;"
    )

    rows_to_insert: dict[tuple[str, str], str] = {}

    def _add(symbol_id: str | None, pack: str, reason: str) -> None:
        if symbol_id and symbol_id in symbols:
            rows_to_insert.setdefault((symbol_id, pack), reason)

    # 1. FastAPI pack
    if "fastapi" in requested_set:
        fastapi_roots: set[str] = set()
        for sid in symbols:
            for root_name, attr_name in decs_by_sym.get(sid, []):
                if (
                    root_name in {"router", "app"} or root_name.endswith("_router")
                ) and attr_name in _FASTAPI_DECORATOR_ATTRS:
                    _add(sid, "fastapi", f"FastAPI decorator @{root_name}.{attr_name}")
                    fastapi_roots.add(sid)

        # FastAPI(lifespan=...)
        for from_mod, _from_sym, to_sym, raw_expr, kwargs_json, line_no in cs_rows:
            if raw_expr == "FastAPI" or (to_sym and str(to_sym).endswith(":FastAPI")):
                try:
                    kwargs = json.loads(str(kwargs_json))
                except json.JSONDecodeError:
                    kwargs = {}
                lifespan_info = kwargs.get("lifespan")
                if isinstance(lifespan_info, dict) and lifespan_info.get("kind") == "name":
                    target_name = str(lifespan_info.get("expr", ""))
                    # Match load ref on same line or module-local symbol
                    matched_sym: str | None = None
                    for _fs, t_id, r_kind, r_line in ref_rows:
                        if (
                            int(r_line) == int(line_no)
                            and str(r_kind) == "load"
                            and str(t_id).endswith(f":{target_name}")
                        ):
                            matched_sym = str(t_id)
                            break
                    if matched_sym is None:
                        cand = f"{from_mod}:{target_name}"
                        if cand in symbols:
                            matched_sym = cand
                    _add(matched_sym, "fastapi", "FastAPI lifespan handler")

        # Depends(fn) callbacks referenced from FastAPI routes or parameter defaults
        for sym_id, def_call, def_expr, p_line in param_rows:
            s_id = str(sym_id)
            if s_id in fastapi_roots and def_expr and "Depends" in str(def_expr):
                if def_call is not None:
                    _add(str(def_call), "fastapi", "FastAPI Depends() provider")
                for fs, t_id, r_kind, r_line in ref_rows:
                    if str(fs) == s_id and int(r_line) == int(p_line) and str(r_kind) == "load":
                        if str(t_id) != str(def_call):
                            _add(str(t_id), "fastapi", "FastAPI Depends() target")

    # 2. pytest pack
    if "pytest" in requested_set:
        for sid, (mid, _pid, name, kind) in symbols.items():
            if kind in {"function", "async_function"} and name.startswith("test_"):
                _add(sid, "pytest", "pytest test function")
            elif kind == "class" and name.startswith("Test"):
                _add(sid, "pytest", "pytest test class")
                for child_id in children_by_parent.get(sid, []):
                    c_name = symbols[child_id][2]
                    if c_name.startswith(("test_", "setup_", "teardown_")):
                        _add(child_id, "pytest", "pytest test class method")
            elif (mid == "conftest" or mid.endswith(".conftest")) and name.startswith("pytest_"):
                _add(sid, "pytest", "pytest conftest hook")
            elif any(
                (root_name == "fixture" or attr_name == "fixture" or root_name == "mark")
                for root_name, attr_name in decs_by_sym.get(sid, [])
            ):
                _add(sid, "pytest", "pytest fixture or marker")

    # 3. pydantic pack (direct + transitive BaseModel subclasses and validators)
    if "pydantic" in requested_set:
        pydantic_queue: deque[str] = deque()
        for cls_id, bases in bases_by_class.items():
            if any(
                b_expr.endswith("BaseModel") or (b_sym and b_sym.endswith(":BaseModel"))
                for b_expr, b_sym in bases
            ):
                _add(cls_id, "pydantic", "Pydantic BaseModel subclass")
                pydantic_queue.append(cls_id)

        seen_models: set[str] = set(pydantic_queue)
        while pydantic_queue:
            cur = pydantic_queue.popleft()
            for sub in subclasses_by_base.get(cur, []):
                if sub not in seen_models:
                    seen_models.add(sub)
                    _add(sub, "pydantic", "Transitive Pydantic BaseModel subclass")
                    pydantic_queue.append(sub)

        for sid in symbols:
            for root_name, attr_name in decs_by_sym.get(sid, []):
                if root_name in _PYDANTIC_VALIDATOR_NAMES or attr_name in _PYDANTIC_VALIDATOR_NAMES:
                    _add(sid, "pydantic", f"Pydantic @{attr_name or root_name}")

    # 4. cli-main pack
    if "cli-main" in requested_set:
        for mod_id in main_guard_mods:
            _add(mod_id, "cli-main", "if __name__ == '__main__' guard")
        for sid in symbols:
            for root_name, attr_name in decs_by_sym.get(sid, []):
                if attr_name in _CLI_DECORATOR_ATTRS or root_name in {"command", "group"}:
                    _add(sid, "cli-main", f"CLI @{root_name}{'.' + attr_name if attr_name else ''}")

    # 5. pyproject-scripts pack
    if "pyproject-scripts" in requested_set:
        pyproject_path = root / "pyproject.toml"
        if pyproject_path.is_file():
            try:
                data = tomllib.loads(pyproject_path.read_text(encoding="utf-8"))
            except (OSError, tomllib.TOMLDecodeError):
                data = {}
            project = data.get("project", {}) if isinstance(data, dict) else {}
            if isinstance(project, dict):
                sections: list[tuple[str, object]] = [
                    ("[project.scripts]", project.get("scripts")),
                    ("[project.gui-scripts]", project.get("gui-scripts")),
                ]
                eps = project.get("entry-points")
                if isinstance(eps, dict):
                    for group_name, group_val in eps.items():
                        sections.append((f"[project.entry-points.{group_name}]", group_val))
                for section_label, mapping in sections:
                    if not isinstance(mapping, dict):
                        continue
                    for ep_name, target_spec in mapping.items():
                        if not isinstance(target_spec, str) or ":" not in target_spec:
                            continue
                        mod_part, attr_part = target_spec.split(":", 1)
                        clean_attr = attr_part.split("[", 1)[0].strip()
                        cand_id = f"{mod_part.strip()}:{clean_attr}"
                        _add(
                            cand_id,
                            "pyproject-scripts",
                            f"pyproject.toml {section_label} '{ep_name}'",
                        )

    with store.conn:
        placeholders = ", ".join("?" for _ in requested)
        store.conn.execute(
            f"DELETE FROM entrypoints WHERE pack IN ({placeholders});",
            tuple(requested),
        )
        store.conn.executemany(
            "INSERT OR REPLACE INTO entrypoints(symbol_id, reason, pack) VALUES (?, ?, ?);",
            [(sid, reason, pack) for (sid, pack), reason in rows_to_insert.items()],
        )

    return len(rows_to_insert)
