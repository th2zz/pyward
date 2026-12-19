use rusqlite::Connection;

use crate::error::PywardError;

/// Current SQLite fact schema version (matches Stage 1 Schema v2).
pub const SCHEMA_VERSION: u32 = 2;

/// Binary cache encoding version stored in `meta.cache_format`.
pub const CACHE_FORMAT_VERSION: &str = "postcard_zstd_v2";

/// The 10 core fact tables plus derived `entrypoints`.
pub const ALL_FACT_TABLES: [&str; 11] = [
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
];

/// All tables in reverse foreign-key drop order.
pub const ALL_TABLES: [&str; 15] = [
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
    "workspace_cache",
    "parse_error_cache",
    "file_cache",
    "meta",
];

/// Names of all secondary indexes on the Schema v2 fact tables.
pub const FACT_INDEX_NAMES: [&str; 12] = [
    "idx_symbols_module",
    "idx_imports_from_to",
    "idx_imports_target",
    "idx_reexports_target",
    "idx_inherits_base",
    "idx_decorators_target",
    "idx_parameters_symbol",
    "idx_refs_from",
    "idx_refs_to",
    "idx_call_sites_from",
    "idx_call_sites_to",
    "idx_dynamic_module",
];

/// Zstd-compressed binary `postcard` cache tables for Pass 1 (`file_cache`) and Pass 2 (`workspace_cache`).
pub const CACHE_SCHEMA_SQL: &str = r"
CREATE TABLE IF NOT EXISTS file_cache (
    file_path    TEXT PRIMARY KEY,
    content_hash TEXT NOT NULL,
    module_id    TEXT NOT NULL,
    is_package   INTEGER NOT NULL CHECK (is_package IN (0, 1)),
    raw_blob     BLOB NOT NULL
);

CREATE TABLE IF NOT EXISTS parse_error_cache (
    file_path    TEXT PRIMARY KEY,
    content_hash TEXT NOT NULL,
    module_id    TEXT NOT NULL,
    is_package   INTEGER NOT NULL CHECK (is_package IN (0, 1)),
    error_msg    TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS workspace_cache (
    id              INTEGER PRIMARY KEY CHECK (id = 1),
    workspace_fp    TEXT NOT NULL,
    core_blob       BLOB NOT NULL,
    refs_blob       BLOB NOT NULL,
    parameters_blob BLOB NOT NULL,
    call_sites_blob BLOB NOT NULL
);
";

/// Schema v2 SQLite DDL for `meta`, the 10 core fact tables, and derived `entrypoints`.
pub const FACT_TABLES_SQL: &str = r"
CREATE TABLE IF NOT EXISTS meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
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
";

/// Secondary indexes on Schema v2 fact tables.
pub const FACT_INDEXES_SQL: &str = r"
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
";

/// Initialize or migrate the SQLite fact and cache database schema.
pub fn init_db(conn: &Connection) -> Result<(), PywardError> {
    conn.execute_batch(
        "PRAGMA foreign_keys = ON;
         PRAGMA synchronous = OFF;
         PRAGMA temp_store = MEMORY;
         PRAGMA cache_size = -16384;",
    )?;

    let existing_meta: Option<String> = conn
        .query_row(
            "SELECT name FROM sqlite_master WHERE type = 'table' AND name = 'meta';",
            [],
            |row| row.get(0),
        )
        .ok();

    if existing_meta.is_some() {
        let current_ver: Option<String> = conn
            .query_row(
                "SELECT value FROM meta WHERE key = 'schema_version';",
                [],
                |row| row.get(0),
            )
            .ok();
        if let Some(ver) = current_ver
            && ver != SCHEMA_VERSION.to_string()
        {
            conn.execute_batch("PRAGMA foreign_keys = OFF;")?;
            for table in ALL_TABLES {
                conn.execute_batch(&format!("DROP TABLE IF EXISTS {table};"))?;
            }
            conn.execute_batch("PRAGMA foreign_keys = ON;")?;
        } else {
            let current_cache_fmt: Option<String> = conn
                .query_row(
                    "SELECT value FROM meta WHERE key = 'cache_format';",
                    [],
                    |row| row.get(0),
                )
                .ok();
            if current_cache_fmt.as_deref() != Some(CACHE_FORMAT_VERSION) {
                conn.execute_batch(
                    "DROP TABLE IF EXISTS workspace_cache;
                     DROP TABLE IF EXISTS file_cache;",
                )?;
            }
        }
    }

    conn.execute_batch(FACT_TABLES_SQL)?;
    conn.execute_batch(CACHE_SCHEMA_SQL)?;
    conn.execute_batch(FACT_INDEXES_SQL)?;
    conn.execute(
        "INSERT OR REPLACE INTO meta(key, value) VALUES ('schema_version', ?1);",
        [SCHEMA_VERSION.to_string()],
    )?;
    conn.execute(
        "INSERT OR REPLACE INTO meta(key, value) VALUES ('cache_format', ?1);",
        [CACHE_FORMAT_VERSION],
    )?;
    Ok(())
}
