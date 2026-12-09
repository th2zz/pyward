"""SQLite fact store, SHA-256 incremental cache, and read-only query interface."""

from __future__ import annotations

import hashlib
import sqlite3
import time
from collections.abc import Sequence
from pathlib import Path
from typing import Any

from pyward.discovery import discover_modules
from pyward.extractor import extract_file_facts
from pyward.models import IndexStats, RawModuleFacts, RawSymbol, ResolvedWorkspace
from pyward.resolver import resolve_workspace
from pyward.schema import ALL_FACT_TABLES, init_db


def _sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def _order_symbols_parent_first(symbols: Sequence[RawSymbol]) -> list[RawSymbol]:
    """Ensure every parent symbol appears before any of its children for FK insertion."""
    by_id = {sym.id: sym for sym in symbols}
    depth_cache: dict[str, int] = {}

    def _depth(sym_id: str) -> int:
        if sym_id in depth_cache:
            return depth_cache[sym_id]
        sym = by_id.get(sym_id)
        if sym is None or sym.parent_symbol_id is None or sym.parent_symbol_id not in by_id:
            depth_cache[sym_id] = 0
            return 0
        d = 1 + _depth(sym.parent_symbol_id)
        depth_cache[sym_id] = d
        return d

    return sorted(symbols, key=lambda s: _depth(s.id))


class FactStore:
    """Manages persistence and incremental caching of Python facts in SQLite."""

    def __init__(self, db_path: Path | str) -> None:
        self.db_path_str = str(db_path)
        if self.db_path_str != ":memory:":
            Path(self.db_path_str).parent.mkdir(parents=True, exist_ok=True)
        self.conn = sqlite3.connect(self.db_path_str)
        init_db(self.conn)

    def __enter__(self) -> FactStore:
        return self

    def __exit__(self, exc_type: object, exc: object, tb: object) -> None:
        self.close()

    def close(self) -> None:
        self.conn.close()

    def get_table_counts(self) -> dict[str, int]:
        counts: dict[str, int] = {}
        for table in ALL_FACT_TABLES:
            row = self.conn.execute(f"SELECT COUNT(*) FROM {table};").fetchone()
            counts[table] = int(row[0]) if row else 0
        return counts

    def get_ref_status_counts(self) -> dict[str, int]:
        counts = {"resolved": 0, "external": 0, "dynamic": 0, "unresolved": 0}
        rows = self.conn.execute(
            "SELECT resolution_status, COUNT(*) FROM refs GROUP BY resolution_status;"
        ).fetchall()
        for status, count in rows:
            counts[str(status)] = int(count)
        return counts

    def query(self, sql: str) -> tuple[list[str], list[tuple[Any, ...]]]:
        """Execute a read-only SQL query and return ``(columns, rows)``."""
        self.conn.execute("PRAGMA query_only = ON;")
        try:
            cursor = self.conn.execute(sql)
            columns = [desc[0] for desc in (cursor.description or ())]
            rows = cursor.fetchall()
            return columns, rows
        finally:
            self.conn.execute("PRAGMA query_only = OFF;")

    def _write_workspace(
        self,
        workspace: ResolvedWorkspace,
        updated_cache: list[tuple[str, str, str, int, str]],
        deleted_paths: Sequence[str],
    ) -> None:
        with self.conn:
            for path in deleted_paths:
                self.conn.execute("DELETE FROM file_cache WHERE file_path = ?;", (path,))

            if updated_cache:
                self.conn.executemany(
                    """
                    INSERT OR REPLACE INTO file_cache(
                        file_path, content_hash, module_id, is_package, raw_json
                    ) VALUES (?, ?, ?, ?, ?);
                    """,
                    updated_cache,
                )

            # Clear derived + 10 fact tables in reverse FK order
            for table in (
                "entrypoints",
                "dynamic_escapes",
                "call_sites",
                "refs",
                "parameters",
                "decorators",
                "inherits",
                "reexports",
                "imports",
                "symbols",
                "modules",
            ):
                self.conn.execute(f"DELETE FROM {table};")

            self.conn.executemany(
                """
                INSERT INTO modules(
                    id, file_path, is_package, content_hash,
                    has_explicit_all, has_dynamic_all, has_main_guard
                ) VALUES (?, ?, ?, ?, ?, ?, ?);
                """,
                [
                    (
                        m.module_id,
                        m.file_path,
                        int(m.is_package),
                        m.content_hash,
                        int(m.has_explicit_all),
                        int(m.has_dynamic_all),
                        int(m.has_main_guard),
                    )
                    for m in workspace.modules
                ],
            )

            ordered_symbols = _order_symbols_parent_first(workspace.symbols)
            self.conn.executemany(
                """
                INSERT INTO symbols(
                    id, module_id, parent_symbol_id, name, kind, visibility,
                    is_exported, is_async, return_annotation_expr, line, col, end_line, end_col
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?);
                """,
                [
                    (
                        s.id,
                        s.module_id,
                        s.parent_symbol_id,
                        s.name,
                        s.kind,
                        s.visibility,
                        int(s.is_exported),
                        int(s.is_async),
                        s.return_annotation_expr,
                        s.line,
                        s.col,
                        s.end_line,
                        s.end_col,
                    )
                    for s in ordered_symbols
                ],
            )

            self.conn.executemany(
                """
                INSERT INTO imports(
                    from_module_id, to_module_id, imported_name, alias, target_symbol_id,
                    is_internal, is_type_checking, is_lazy, in_symbol_id, line, col
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?);
                """,
                [
                    (
                        imp.from_module_id,
                        imp.to_module_id,
                        imp.imported_name,
                        imp.alias,
                        imp.target_symbol_id,
                        int(imp.is_internal),
                        int(imp.is_type_checking),
                        int(imp.is_lazy),
                        imp.in_symbol_id,
                        imp.line,
                        imp.col,
                    )
                    for imp in workspace.imports
                ],
            )

            self.conn.executemany(
                """
                INSERT INTO reexports(
                    exporting_module_id, exported_name, target_symbol_id, is_in_all, line, col
                ) VALUES (?, ?, ?, ?, ?, ?);
                """,
                [
                    (
                        rx.exporting_module_id,
                        rx.exported_name,
                        rx.target_symbol_id,
                        int(rx.is_in_all),
                        rx.line,
                        rx.col,
                    )
                    for rx in workspace.reexports
                ],
            )

            self.conn.executemany(
                """
                INSERT INTO inherits(
                    class_symbol_id, base_expr, base_symbol_id, position, line, col
                ) VALUES (?, ?, ?, ?, ?, ?);
                """,
                [
                    (
                        inh.class_symbol_id,
                        inh.base_expr,
                        inh.base_symbol_id,
                        inh.position,
                        inh.line,
                        inh.col,
                    )
                    for inh in workspace.inherits
                ],
            )

            self.conn.executemany(
                """
                INSERT INTO decorators(
                    target_symbol_id, decorator_expr, resolved_symbol_id,
                    root_name, attr_name, is_call, arg_summary_json, line, col
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?);
                """,
                [
                    (
                        dec.target_symbol_id,
                        dec.decorator_expr,
                        dec.resolved_symbol_id,
                        dec.root_name,
                        dec.attr_name,
                        int(dec.is_call),
                        dec.arg_summary_json,
                        dec.line,
                        dec.col,
                    )
                    for dec in workspace.decorators
                ],
            )

            self.conn.executemany(
                """
                INSERT INTO parameters(
                    symbol_id, name, position, kind, annotation_expr, annotation_symbol_id,
                    default_expr, default_call_symbol_id, line, col
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?);
                """,
                [
                    (
                        p.symbol_id,
                        p.name,
                        p.position,
                        p.kind,
                        p.annotation_expr,
                        p.annotation_symbol_id,
                        p.default_expr,
                        p.default_call_symbol_id,
                        p.line,
                        p.col,
                    )
                    for p in workspace.parameters
                ],
            )

            self.conn.executemany(
                """
                INSERT INTO refs(
                    from_module_id, from_symbol_id, to_symbol_id, raw_expr,
                    ref_kind, resolution_status, line, col
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?);
                """,
                [
                    (
                        r.from_module_id,
                        r.from_symbol_id,
                        r.to_symbol_id,
                        r.raw_expr,
                        r.ref_kind,
                        r.resolution_status,
                        r.line,
                        r.col,
                    )
                    for r in workspace.refs
                ],
            )

            self.conn.executemany(
                """
                INSERT INTO call_sites(
                    from_module_id, from_symbol_id, to_symbol_id, raw_expr,
                    arg_count, pos_args_json, kwargs_json, in_loop, in_async, line, col
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?);
                """,
                [
                    (
                        cs.from_module_id,
                        cs.from_symbol_id,
                        cs.to_symbol_id,
                        cs.raw_expr,
                        cs.arg_count,
                        cs.pos_args_json,
                        cs.kwargs_json,
                        int(cs.in_loop),
                        int(cs.in_async),
                        cs.line,
                        cs.col,
                    )
                    for cs in workspace.call_sites
                ],
            )

            self.conn.executemany(
                """
                INSERT INTO dynamic_escapes(
                    module_id, symbol_id, kind, target_hint, line, col
                ) VALUES (?, ?, ?, ?, ?, ?);
                """,
                [
                    (
                        d.module_id,
                        d.symbol_id,
                        d.kind,
                        d.target_hint,
                        d.line,
                        d.col,
                    )
                    for d in workspace.dynamic_escapes
                ],
            )

    def index(
        self,
        root: Path,
        source_roots: Sequence[Path] | None = None,
        force: bool = False,
    ) -> IndexStats:
        """Incrementally extract and link workspace facts into SQLite."""
        started = time.perf_counter()
        discovered = discover_modules(root, source_roots=source_roots)

        cached_rows: dict[str, tuple[str, str, int, str]] = {}
        if not force:
            for row in self.conn.execute(
                "SELECT file_path, content_hash, module_id, is_package, raw_json FROM file_cache;"
            ).fetchall():
                cached_rows[str(row[0])] = (str(row[1]), str(row[2]), int(row[3]), str(row[4]))
        else:
            with self.conn:
                self.conn.execute("DELETE FROM file_cache;")

        discovered_paths = {m.file_path for m in discovered}
        deleted_paths = sorted(set(cached_rows.keys()) - discovered_paths)

        raw_modules: list[RawModuleFacts] = []
        updated_cache: list[tuple[str, str, str, int, str]] = []
        parse_errors: list[str] = []
        cache_hits = 0
        cache_misses = 0

        for mod in discovered:
            try:
                raw_bytes = mod.abs_path.read_bytes()
            except OSError as exc:
                parse_errors.append(f"{mod.file_path}: {exc}")
                continue

            content_hash = _sha256_bytes(raw_bytes)
            cached = cached_rows.get(mod.file_path)
            if (
                cached is not None
                and cached[0] == content_hash
                and cached[1] == mod.module_id
                and bool(cached[2]) == mod.is_package
            ):
                raw_modules.append(RawModuleFacts.from_json(cached[3]))
                cache_hits += 1
                continue

            cache_misses += 1
            try:
                source = raw_bytes.decode("utf-8")
                facts = extract_file_facts(
                    file_path=mod.file_path,
                    source=source,
                    module_id=mod.module_id,
                    is_package=mod.is_package,
                    content_hash=content_hash,
                )
            except (UnicodeDecodeError, SyntaxError) as exc:
                parse_errors.append(f"{mod.file_path}: {exc}")
                if mod.file_path in cached_rows:
                    deleted_paths.append(mod.file_path)
                continue

            raw_modules.append(facts)
            updated_cache.append(
                (
                    mod.file_path,
                    content_hash,
                    mod.module_id,
                    int(mod.is_package),
                    facts.to_json(),
                )
            )

        existing_mod_count_row = self.conn.execute("SELECT COUNT(*) FROM modules;").fetchone()
        existing_mod_count = int(existing_mod_count_row[0]) if existing_mod_count_row else 0

        needs_relink = (
            force
            or cache_misses > 0
            or len(deleted_paths) > 0
            or existing_mod_count != len(raw_modules)
        )

        if needs_relink:
            workspace = resolve_workspace(raw_modules)
            self._write_workspace(workspace, updated_cache, deleted_paths)

        elapsed_ms = (time.perf_counter() - started) * 1000.0
        return IndexStats(
            total_files=len(discovered),
            cache_hits=cache_hits,
            cache_misses=cache_misses,
            deleted_files=len(deleted_paths),
            parse_errors=parse_errors,
            table_counts=self.get_table_counts(),
            ref_status_counts=self.get_ref_status_counts(),
            elapsed_ms=round(elapsed_ms, 2),
            db_path=self.db_path_str,
        )


def index_project(
    root: Path,
    db_path: Path | str | None = None,
    source_roots: Sequence[Path] | None = None,
    force: bool = False,
) -> IndexStats:
    """Index ``root`` into ``db_path`` (defaults to ``<root>/.pyward/cache.sqlite``)."""
    resolved_root = root.resolve()
    target_db: Path | str = (
        resolved_root / ".pyward" / "cache.sqlite" if db_path is None else db_path
    )
    with FactStore(target_db) as store:
        return store.index(resolved_root, source_roots=source_roots, force=force)
