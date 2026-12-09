"""Data models for Pass 1 per-file facts, Pass 2 resolved workspace, and indexing stats."""

from __future__ import annotations

import json
from dataclasses import asdict, dataclass, field
from typing import Any


@dataclass(slots=True)
class RawSymbol:
    id: str
    module_id: str
    parent_symbol_id: str | None
    name: str
    kind: str
    visibility: str
    is_exported: bool
    line: int
    col: int
    end_line: int
    end_col: int
    is_top_level: bool = False
    is_async: bool = False
    return_annotation_expr: str | None = None


@dataclass(slots=True)
class RawImport:
    from_module_id: str
    to_module_id: str
    imported_name: str | None
    alias: str
    is_type_checking: bool
    is_lazy: bool
    in_symbol_id: str | None
    line: int
    col: int
    is_redundant_alias: bool = False


@dataclass(slots=True)
class RawInherit:
    class_symbol_id: str
    base_expr: str
    position: int
    line: int
    col: int


@dataclass(slots=True)
class RawDecorator:
    target_symbol_id: str
    decorator_expr: str
    root_name: str
    attr_name: str | None
    is_call: bool
    arg_summary_json: str
    line: int
    col: int
    target_expr: str | None = None


@dataclass(slots=True)
class RawParameter:
    symbol_id: str
    name: str
    position: int
    kind: str
    annotation_expr: str | None
    primary_annotation_expr: str | None
    default_expr: str | None
    default_call_expr: str | None
    line: int
    col: int


@dataclass(slots=True)
class RawRef:
    from_module_id: str
    from_symbol_id: str
    raw_expr: str
    ref_kind: str
    line: int
    col: int
    target_expr: str | None = None
    is_local_root: bool = False


@dataclass(slots=True)
class RawCallSite:
    from_module_id: str
    from_symbol_id: str
    raw_expr: str
    arg_count: int
    pos_args_json: str
    kwargs_json: str
    in_loop: bool
    in_async: bool
    line: int
    col: int
    target_expr: str | None = None
    is_local_root: bool = False


@dataclass(slots=True)
class RawDynamicEscape:
    module_id: str
    symbol_id: str | None
    kind: str
    target_hint: str | None
    line: int
    col: int


@dataclass(slots=True)
class RawModuleFacts:
    module_id: str
    file_path: str
    is_package: bool
    content_hash: str
    has_explicit_all: bool
    has_dynamic_all: bool
    has_main_guard: bool = False
    explicit_all_names: list[str] = field(default_factory=list)
    symbols: list[RawSymbol] = field(default_factory=list)
    imports: list[RawImport] = field(default_factory=list)
    inherits: list[RawInherit] = field(default_factory=list)
    decorators: list[RawDecorator] = field(default_factory=list)
    parameters: list[RawParameter] = field(default_factory=list)
    refs: list[RawRef] = field(default_factory=list)
    call_sites: list[RawCallSite] = field(default_factory=list)
    dynamic_escapes: list[RawDynamicEscape] = field(default_factory=list)

    def to_json(self) -> str:
        """Serialize raw facts to a JSON string for file_cache storage."""
        return json.dumps(asdict(self), separators=(",", ":"))

    @classmethod
    def from_json(cls, payload: str) -> RawModuleFacts:
        """Deserialize raw facts from a cached JSON payload."""
        data: dict[str, Any] = json.loads(payload)
        return cls(
            module_id=data["module_id"],
            file_path=data["file_path"],
            is_package=data["is_package"],
            content_hash=data["content_hash"],
            has_explicit_all=data["has_explicit_all"],
            has_dynamic_all=data["has_dynamic_all"],
            has_main_guard=data.get("has_main_guard", False),
            explicit_all_names=list(data.get("explicit_all_names", [])),
            symbols=[RawSymbol(**item) for item in data.get("symbols", [])],
            imports=[RawImport(**item) for item in data.get("imports", [])],
            inherits=[RawInherit(**item) for item in data.get("inherits", [])],
            decorators=[RawDecorator(**item) for item in data.get("decorators", [])],
            parameters=[RawParameter(**item) for item in data.get("parameters", [])],
            refs=[RawRef(**item) for item in data.get("refs", [])],
            call_sites=[RawCallSite(**item) for item in data.get("call_sites", [])],
            dynamic_escapes=[RawDynamicEscape(**item) for item in data.get("dynamic_escapes", [])],
        )


@dataclass(slots=True)
class ResolvedImport:
    from_module_id: str
    to_module_id: str
    imported_name: str | None
    alias: str
    target_symbol_id: str | None
    is_internal: bool
    is_type_checking: bool
    is_lazy: bool
    in_symbol_id: str | None
    line: int
    col: int


@dataclass(slots=True)
class ResolvedReexport:
    exporting_module_id: str
    exported_name: str
    target_symbol_id: str
    is_in_all: bool
    line: int
    col: int


@dataclass(slots=True)
class ResolvedInherit:
    class_symbol_id: str
    base_expr: str
    base_symbol_id: str | None
    position: int
    line: int
    col: int


@dataclass(slots=True)
class ResolvedDecorator:
    target_symbol_id: str
    decorator_expr: str
    resolved_symbol_id: str | None
    root_name: str
    attr_name: str | None
    is_call: bool
    arg_summary_json: str
    line: int
    col: int


@dataclass(slots=True)
class ResolvedParameter:
    symbol_id: str
    name: str
    position: int
    kind: str
    annotation_expr: str | None
    annotation_symbol_id: str | None
    default_expr: str | None
    default_call_symbol_id: str | None
    line: int
    col: int


@dataclass(slots=True)
class ResolvedRef:
    from_module_id: str
    from_symbol_id: str
    to_symbol_id: str | None
    raw_expr: str
    ref_kind: str
    resolution_status: str
    line: int
    col: int


@dataclass(slots=True)
class ResolvedCallSite:
    from_module_id: str
    from_symbol_id: str
    to_symbol_id: str | None
    raw_expr: str
    arg_count: int
    pos_args_json: str
    kwargs_json: str
    in_loop: bool
    in_async: bool
    line: int
    col: int


@dataclass(slots=True)
class ResolvedWorkspace:
    modules: list[RawModuleFacts]
    symbols: list[RawSymbol]
    imports: list[ResolvedImport]
    reexports: list[ResolvedReexport]
    inherits: list[ResolvedInherit]
    decorators: list[ResolvedDecorator]
    parameters: list[ResolvedParameter]
    refs: list[ResolvedRef]
    call_sites: list[ResolvedCallSite]
    dynamic_escapes: list[RawDynamicEscape]


@dataclass(slots=True)
class IndexStats:
    total_files: int
    cache_hits: int
    cache_misses: int
    deleted_files: int
    parse_errors: list[str]
    table_counts: dict[str, int]
    ref_status_counts: dict[str, int]
    elapsed_ms: float
    db_path: str
