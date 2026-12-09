"""SQLite schema definition and initialization for pyward's fact store."""

from __future__ import annotations

import sqlite3

SCHEMA_VERSION = 2

ALL_FACT_TABLES: tuple[str, ...] = (
    "modules",
    "symbols",
    "imports",
    "reexports",
    "inherits",
    "decorators",
    "parameters",
    "refs",
    "call_sites",
    "dynamic_escapes",
    "entrypoints",
)

ALL_TABLES: tuple[str, ...] = (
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
    "file_cache",
    "meta",
)

SCHEMA_SQL = """
CREATE TABLE IF NOT EXISTS meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS file_cache (
    file_path    TEXT PRIMARY KEY,
    content_hash TEXT NOT NULL,
    module_id    TEXT NOT NULL,
    is_package   INTEGER NOT NULL CHECK (is_package IN (0, 1)),
    raw_json     TEXT NOT NULL
);

-- 1. Python modules discovered in the workspace
CREATE TABLE IF NOT EXISTS modules (
    id               TEXT PRIMARY KEY,
    file_path        TEXT NOT NULL UNIQUE,
    is_package       INTEGER NOT NULL CHECK (is_package IN (0, 1)),
    content_hash     TEXT NOT NULL,
    has_explicit_all INTEGER NOT NULL DEFAULT 0 CHECK (has_explicit_all IN (0, 1)),
    has_dynamic_all  INTEGER NOT NULL DEFAULT 0 CHECK (has_dynamic_all IN (0, 1)),
    has_main_guard   INTEGER NOT NULL DEFAULT 0 CHECK (has_main_guard IN (0, 1))
);

-- 2. Named definitions within modules
CREATE TABLE IF NOT EXISTS symbols (
    id                     TEXT PRIMARY KEY,
    module_id              TEXT NOT NULL REFERENCES modules(id) ON DELETE CASCADE,
    parent_symbol_id       TEXT REFERENCES symbols(id) ON DELETE CASCADE,
    name                   TEXT NOT NULL,
    kind                   TEXT NOT NULL CHECK (
        kind IN ('module', 'class', 'function', 'async_function', 'method', 'variable')
    ),
    visibility             TEXT NOT NULL CHECK (visibility IN ('public', 'internal', 'private')),
    is_exported            INTEGER NOT NULL DEFAULT 0 CHECK (is_exported IN (0, 1)),
    is_async               INTEGER NOT NULL DEFAULT 0 CHECK (is_async IN (0, 1)),
    return_annotation_expr TEXT,
    line                   INTEGER NOT NULL,
    col                    INTEGER NOT NULL,
    end_line               INTEGER NOT NULL,
    end_col                INTEGER NOT NULL
);

-- 3. Import edges and symbol bindings
CREATE TABLE IF NOT EXISTS imports (
    id               INTEGER PRIMARY KEY AUTOINCREMENT,
    from_module_id   TEXT NOT NULL REFERENCES modules(id) ON DELETE CASCADE,
    to_module_id     TEXT NOT NULL,
    imported_name    TEXT,
    alias            TEXT NOT NULL,
    target_symbol_id TEXT,
    is_internal      INTEGER NOT NULL CHECK (is_internal IN (0, 1)),
    is_type_checking INTEGER NOT NULL DEFAULT 0 CHECK (is_type_checking IN (0, 1)),
    is_lazy          INTEGER NOT NULL DEFAULT 0 CHECK (is_lazy IN (0, 1)),
    in_symbol_id     TEXT REFERENCES symbols(id) ON DELETE CASCADE,
    line             INTEGER NOT NULL,
    col              INTEGER NOT NULL
);

-- 4. Package/module re-exports
CREATE TABLE IF NOT EXISTS reexports (
    id                  INTEGER PRIMARY KEY AUTOINCREMENT,
    exporting_module_id TEXT NOT NULL REFERENCES modules(id) ON DELETE CASCADE,
    exported_name       TEXT NOT NULL,
    target_symbol_id    TEXT NOT NULL,
    is_in_all           INTEGER NOT NULL DEFAULT 0 CHECK (is_in_all IN (0, 1)),
    line                INTEGER NOT NULL,
    col                 INTEGER NOT NULL
);

-- 5. Class inheritance edges
CREATE TABLE IF NOT EXISTS inherits (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    class_symbol_id TEXT NOT NULL REFERENCES symbols(id) ON DELETE CASCADE,
    base_expr       TEXT NOT NULL,
    base_symbol_id  TEXT,
    position        INTEGER NOT NULL,
    line            INTEGER NOT NULL,
    col             INTEGER NOT NULL
);

-- 6. Decorators attached to classes, functions, and methods
CREATE TABLE IF NOT EXISTS decorators (
    id                 INTEGER PRIMARY KEY AUTOINCREMENT,
    target_symbol_id   TEXT NOT NULL REFERENCES symbols(id) ON DELETE CASCADE,
    decorator_expr     TEXT NOT NULL,
    resolved_symbol_id TEXT,
    root_name          TEXT NOT NULL,
    attr_name          TEXT,
    is_call            INTEGER NOT NULL CHECK (is_call IN (0, 1)),
    arg_summary_json   TEXT NOT NULL DEFAULT '{}',
    line               INTEGER NOT NULL,
    col                INTEGER NOT NULL
);

-- 7. Callable parameters
CREATE TABLE IF NOT EXISTS parameters (
    id                     INTEGER PRIMARY KEY AUTOINCREMENT,
    symbol_id              TEXT NOT NULL REFERENCES symbols(id) ON DELETE CASCADE,
    name                   TEXT NOT NULL,
    position               INTEGER NOT NULL,
    kind                   TEXT NOT NULL CHECK (
        kind IN ('posonly', 'arg', 'vararg', 'kwonly', 'kwarg')
    ),
    annotation_expr        TEXT,
    annotation_symbol_id   TEXT,
    default_expr           TEXT,
    default_call_symbol_id TEXT,
    line                   INTEGER NOT NULL,
    col                    INTEGER NOT NULL
);

-- 8. Cross-file and intra-module references
CREATE TABLE IF NOT EXISTS refs (
    id                INTEGER PRIMARY KEY AUTOINCREMENT,
    from_module_id    TEXT NOT NULL REFERENCES modules(id) ON DELETE CASCADE,
    from_symbol_id    TEXT NOT NULL REFERENCES symbols(id) ON DELETE CASCADE,
    to_symbol_id      TEXT,
    raw_expr          TEXT NOT NULL,
    ref_kind          TEXT NOT NULL CHECK (
        ref_kind IN ('call', 'load', 'annotation', 'attribute')
    ),
    resolution_status TEXT NOT NULL CHECK (
        resolution_status IN ('resolved', 'external', 'dynamic', 'unresolved')
    ),
    line              INTEGER NOT NULL,
    col               INTEGER NOT NULL
);

-- 9. Call-site argument & context metadata
CREATE TABLE IF NOT EXISTS call_sites (
    id             INTEGER PRIMARY KEY AUTOINCREMENT,
    from_module_id TEXT NOT NULL REFERENCES modules(id) ON DELETE CASCADE,
    from_symbol_id TEXT NOT NULL REFERENCES symbols(id) ON DELETE CASCADE,
    to_symbol_id   TEXT,
    raw_expr       TEXT NOT NULL,
    arg_count      INTEGER NOT NULL,
    pos_args_json  TEXT NOT NULL DEFAULT '[]',
    kwargs_json    TEXT NOT NULL DEFAULT '{}',
    in_loop        INTEGER NOT NULL DEFAULT 0 CHECK (in_loop IN (0, 1)),
    in_async       INTEGER NOT NULL DEFAULT 0 CHECK (in_async IN (0, 1)),
    line           INTEGER NOT NULL,
    col            INTEGER NOT NULL
);

-- 10. Dynamic language features that limit static certainty
CREATE TABLE IF NOT EXISTS dynamic_escapes (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    module_id   TEXT NOT NULL REFERENCES modules(id) ON DELETE CASCADE,
    symbol_id   TEXT REFERENCES symbols(id) ON DELETE CASCADE,
    kind        TEXT NOT NULL CHECK (kind IN (
                    'getattr', 'importlib', 'globals_locals',
                    'exec_eval', 'wildcard_import', 'dynamic_all'
                )),
    target_hint TEXT,
    line        INTEGER NOT NULL,
    col         INTEGER NOT NULL
);

-- Derived relation populated by framework entry-point packs (M4)
CREATE TABLE IF NOT EXISTS entrypoints (
    symbol_id TEXT NOT NULL REFERENCES symbols(id) ON DELETE CASCADE,
    reason    TEXT NOT NULL,
    pack      TEXT NOT NULL,
    PRIMARY KEY (symbol_id, pack)
);

CREATE INDEX IF NOT EXISTS idx_symbols_module ON symbols(module_id);
CREATE INDEX IF NOT EXISTS idx_imports_from_to ON imports(from_module_id, to_module_id);
CREATE INDEX IF NOT EXISTS idx_imports_target ON imports(target_symbol_id);
CREATE INDEX IF NOT EXISTS idx_reexports_target ON reexports(target_symbol_id);
CREATE INDEX IF NOT EXISTS idx_inherits_base ON inherits(base_symbol_id);
CREATE INDEX IF NOT EXISTS idx_decorators_target ON decorators(target_symbol_id);
CREATE INDEX IF NOT EXISTS idx_parameters_symbol ON parameters(symbol_id);
CREATE INDEX IF NOT EXISTS idx_refs_from ON refs(from_symbol_id);
CREATE INDEX IF NOT EXISTS idx_refs_to ON refs(to_symbol_id);
CREATE INDEX IF NOT EXISTS idx_call_sites_from ON call_sites(from_symbol_id);
CREATE INDEX IF NOT EXISTS idx_call_sites_to ON call_sites(to_symbol_id);
CREATE INDEX IF NOT EXISTS idx_dynamic_module ON dynamic_escapes(module_id);
"""


def init_db(conn: sqlite3.Connection) -> None:
    """Initialize or migrate the SQLite fact database schema."""
    conn.execute("PRAGMA foreign_keys = ON;")

    existing_meta = conn.execute(
        "SELECT name FROM sqlite_master WHERE type = 'table' AND name = 'meta';"
    ).fetchone()
    if existing_meta is not None:
        row = conn.execute("SELECT value FROM meta WHERE key = 'schema_version';").fetchone()
        if row is not None and row[0] != str(SCHEMA_VERSION):
            conn.execute("PRAGMA foreign_keys = OFF;")
            for table in ALL_TABLES:
                conn.execute(f"DROP TABLE IF EXISTS {table};")
            conn.execute("PRAGMA foreign_keys = ON;")

    conn.executescript(SCHEMA_SQL)
    conn.execute(
        "INSERT OR REPLACE INTO meta(key, value) VALUES ('schema_version', ?);",
        (str(SCHEMA_VERSION),),
    )
    conn.commit()
