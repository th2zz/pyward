use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use rayon::prelude::*;
use rusqlite::types::ValueRef;
use rusqlite::{Connection, Transaction, params};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::discovery::{DiscoveredModule, discover_modules};
use crate::error::PywardError;
use crate::extractor::extract_file_facts;
use crate::models::{IndexStats, RawModuleFacts, RawSymbol, ResolvedWorkspace};
use crate::resolver::resolve_workspace;
use crate::schema::{ALL_FACT_TABLES, init_db};

struct QueryOnlyGuard<'a>(&'a Connection);

impl Drop for QueryOnlyGuard<'_> {
    fn drop(&mut self) {
        let _ = self.0.execute_batch("PRAGMA query_only = OFF;");
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

fn compute_depth<'a>(
    sym_id: &'a str,
    by_id: &HashMap<&'a str, &'a RawSymbol>,
    cache: &mut HashMap<&'a str, usize>,
) -> usize {
    if let Some(&d) = cache.get(sym_id) {
        return d;
    }
    let d = match by_id
        .get(sym_id)
        .and_then(|s| s.parent_symbol_id.as_deref())
    {
        Some(parent_id) if by_id.contains_key(parent_id) && parent_id != sym_id => {
            1 + compute_depth(parent_id, by_id, cache)
        }
        _ => 0,
    };
    cache.insert(sym_id, d);
    d
}

fn order_symbols_parent_first(symbols: &[RawSymbol]) -> Vec<RawSymbol> {
    let by_id: HashMap<&str, &RawSymbol> = symbols.iter().map(|s| (s.id.as_str(), s)).collect();
    let mut depth_cache: HashMap<&str, usize> = HashMap::with_capacity(symbols.len());

    let mut with_depth: Vec<(usize, usize, RawSymbol)> = symbols
        .iter()
        .enumerate()
        .map(|(idx, sym)| {
            (
                compute_depth(sym.id.as_str(), &by_id, &mut depth_cache),
                idx,
                sym.clone(),
            )
        })
        .collect();
    with_depth.sort_by_key(|(depth, idx, _)| (*depth, *idx));
    with_depth.into_iter().map(|(_, _, sym)| sym).collect()
}

fn sqlite_value_to_json(val: ValueRef<'_>) -> Value {
    match val {
        ValueRef::Null => Value::Null,
        ValueRef::Integer(i) => Value::from(i),
        ValueRef::Real(f) => Value::from(f),
        ValueRef::Text(bytes) => Value::String(String::from_utf8_lossy(bytes).into_owned()),
        ValueRef::Blob(bytes) => Value::Array(bytes.iter().map(|&b| Value::from(b)).collect()),
    }
}

struct CachedFileRow {
    content_hash: String,
    module_id: String,
    is_package: bool,
    raw_json: String,
}

enum DiscoveryItem {
    Cached {
        facts: RawModuleFacts,
    },
    Extract {
        module: DiscoveredModule,
        content_hash: String,
        source: String,
    },
    Error {
        file_path: String,
        message: String,
        was_cached: bool,
    },
}

/// Manages persistence and incremental caching of Python facts in SQLite.
pub struct FactStore {
    conn: Connection,
    db_path_str: String,
}

impl FactStore {
    /// Open or create a SQLite fact store at `db_path` (supports `":memory:"`).
    pub fn open(db_path: &str) -> Result<Self, PywardError> {
        let conn = if db_path == ":memory:" {
            Connection::open_in_memory()?
        } else {
            let path = Path::new(db_path);
            if let Some(parent) = path.parent()
                && !parent.as_os_str().is_empty()
            {
                fs::create_dir_all(parent)?;
            }
            Connection::open(path)?
        };
        init_db(&conn)?;
        Ok(Self {
            conn,
            db_path_str: db_path.to_owned(),
        })
    }

    pub fn db_path(&self) -> &str {
        &self.db_path_str
    }

    pub(crate) fn conn_mut(&mut self) -> &mut Connection {
        &mut self.conn
    }

    /// Return row counts for the 10 core fact tables plus `entrypoints`.
    pub fn get_table_counts(&self) -> Result<BTreeMap<String, usize>, PywardError> {
        let mut counts = BTreeMap::new();
        for table in ALL_FACT_TABLES {
            let sql = format!("SELECT COUNT(*) FROM {table};");
            let count: i64 = self.conn.query_row(&sql, [], |row| row.get(0))?;
            let count_usize = usize::try_from(count).unwrap_or(0);
            counts.insert(table.to_owned(), count_usize);
        }
        Ok(counts)
    }

    /// Return reference resolution status counts.
    pub fn get_ref_status_counts(&self) -> Result<BTreeMap<String, usize>, PywardError> {
        let mut counts = BTreeMap::new();
        for key in ["resolved", "external", "dynamic", "unresolved"] {
            counts.insert(key.to_owned(), 0);
        }
        let mut stmt = self
            .conn
            .prepare("SELECT resolution_status, COUNT(*) FROM refs GROUP BY resolution_status;")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let status: String = row.get(0)?;
            let count: i64 = row.get(1)?;
            counts.insert(status, usize::try_from(count).unwrap_or(0));
        }
        Ok(counts)
    }

    /// Execute a read-only SQL query and return `(columns, rows)`.
    pub fn query(&self, sql: &str) -> Result<(Vec<String>, Vec<Vec<Value>>), PywardError> {
        self.conn.execute_batch("PRAGMA query_only = ON;")?;
        let _guard = QueryOnlyGuard(&self.conn);

        let mut stmt = self.conn.prepare(sql)?;
        let columns: Vec<String> = stmt
            .column_names()
            .into_iter()
            .map(ToOwned::to_owned)
            .collect();
        let col_count = columns.len();
        let mut rows_iter = stmt.query([])?;
        let mut rows_out = Vec::new();
        while let Some(row) = rows_iter.next()? {
            let mut record = Vec::with_capacity(col_count);
            for idx in 0..col_count {
                record.push(sqlite_value_to_json(row.get_ref(idx)?));
            }
            rows_out.push(record);
        }
        Ok((columns, rows_out))
    }

    /// Incrementally extract, cross-link, and persist workspace facts into SQLite.
    pub fn index(
        &mut self,
        root: &Path,
        source_roots: Option<&[PathBuf]>,
        force: bool,
    ) -> Result<IndexStats, PywardError> {
        let started = Instant::now();
        let discovered = discover_modules(root, source_roots)?;

        let mut cached_rows: HashMap<String, CachedFileRow> = HashMap::new();
        if force {
            let tx = self.conn.transaction()?;
            tx.execute("DELETE FROM file_cache;", [])?;
            tx.commit()?;
        } else {
            let mut stmt = self.conn.prepare(
                "SELECT file_path, content_hash, module_id, is_package, raw_json FROM file_cache;",
            )?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                let file_path: String = row.get(0)?;
                let content_hash: String = row.get(1)?;
                let module_id: String = row.get(2)?;
                let is_pkg_int: i64 = row.get(3)?;
                let raw_json: String = row.get(4)?;
                cached_rows.insert(
                    file_path,
                    CachedFileRow {
                        content_hash,
                        module_id,
                        is_package: is_pkg_int != 0,
                        raw_json,
                    },
                );
            }
        }

        let discovered_paths: BTreeSet<&str> =
            discovered.iter().map(|m| m.file_path.as_str()).collect();
        let mut deleted_paths: Vec<String> = cached_rows
            .keys()
            .filter(|path| !discovered_paths.contains(path.as_str()))
            .cloned()
            .collect();
        deleted_paths.sort();

        let mut cache_hits = 0usize;
        let mut cache_misses = 0usize;
        let mut items = Vec::with_capacity(discovered.len());

        for mod_info in &discovered {
            let raw_bytes = match fs::read(&mod_info.abs_path) {
                Ok(bytes) => bytes,
                Err(exc) => {
                    items.push(DiscoveryItem::Error {
                        file_path: mod_info.file_path.clone(),
                        message: format!("{}: {exc}", mod_info.file_path),
                        was_cached: false,
                    });
                    continue;
                }
            };

            let content_hash = sha256_hex(&raw_bytes);
            if let Some(cached) = cached_rows.get(&mod_info.file_path)
                && cached.content_hash == content_hash
                && cached.module_id == mod_info.module_id
                && cached.is_package == mod_info.is_package
            {
                let facts: RawModuleFacts = serde_json::from_str(&cached.raw_json)?;
                cache_hits += 1;
                items.push(DiscoveryItem::Cached { facts });
                continue;
            }

            cache_misses += 1;
            match String::from_utf8(raw_bytes) {
                Ok(source) => {
                    items.push(DiscoveryItem::Extract {
                        module: mod_info.clone(),
                        content_hash,
                        source,
                    });
                }
                Err(exc) => {
                    items.push(DiscoveryItem::Error {
                        file_path: mod_info.file_path.clone(),
                        message: format!("{}: {exc}", mod_info.file_path),
                        was_cached: cached_rows.contains_key(&mod_info.file_path),
                    });
                }
            }
        }

        let extracted_results: Vec<Result<Option<RawModuleFacts>, String>> = items
            .par_iter()
            .map(|item| match item {
                DiscoveryItem::Extract {
                    module,
                    content_hash,
                    source,
                } => extract_file_facts(
                    &module.file_path,
                    source,
                    &module.module_id,
                    module.is_package,
                    content_hash,
                )
                .map(Some)
                .map_err(|err| format!("{}: {err}", module.file_path)),
                DiscoveryItem::Cached { .. } | DiscoveryItem::Error { .. } => Ok(None),
            })
            .collect();

        let mut raw_modules = Vec::with_capacity(discovered.len());
        let mut updated_cache: Vec<(String, String, String, i64, String)> = Vec::new();
        let mut parse_errors = Vec::new();

        for (item, extracted) in items.into_iter().zip(extracted_results) {
            match item {
                DiscoveryItem::Cached { facts } => raw_modules.push(facts),
                DiscoveryItem::Error {
                    file_path,
                    message,
                    was_cached,
                } => {
                    parse_errors.push(message);
                    if was_cached {
                        deleted_paths.push(file_path);
                    }
                }
                DiscoveryItem::Extract {
                    module,
                    content_hash,
                    ..
                } => match extracted {
                    Ok(Some(facts)) => {
                        let raw_json = serde_json::to_string(&facts)?;
                        updated_cache.push((
                            module.file_path,
                            content_hash,
                            module.module_id,
                            i64::from(module.is_package),
                            raw_json,
                        ));
                        raw_modules.push(facts);
                    }
                    Ok(None) => {}
                    Err(msg) => {
                        parse_errors.push(msg);
                        if cached_rows.contains_key(&module.file_path) {
                            deleted_paths.push(module.file_path);
                        }
                    }
                },
            }
        }

        let existing_mod_count_i64: i64 =
            self.conn
                .query_row("SELECT COUNT(*) FROM modules;", [], |row| row.get(0))?;
        let existing_mod_count = usize::try_from(existing_mod_count_i64).unwrap_or(0);

        let needs_relink = force
            || cache_misses > 0
            || !deleted_paths.is_empty()
            || existing_mod_count != raw_modules.len();

        if needs_relink {
            let workspace = resolve_workspace(&raw_modules);
            let tx = self.conn.transaction()?;
            write_workspace(&tx, &workspace, &updated_cache, &deleted_paths)?;
            tx.commit()?;
        }

        let elapsed_ms = (started.elapsed().as_secs_f64() * 1000.0 * 100.0).round() / 100.0;
        Ok(IndexStats {
            total_files: discovered.len(),
            cache_hits,
            cache_misses,
            deleted_files: deleted_paths.len(),
            parse_errors,
            table_counts: self.get_table_counts()?,
            ref_status_counts: self.get_ref_status_counts()?,
            elapsed_ms,
            db_path: self.db_path_str.clone(),
        })
    }
}

fn write_workspace(
    tx: &Transaction<'_>,
    workspace: &ResolvedWorkspace,
    updated_cache: &[(String, String, String, i64, String)],
    deleted_paths: &[String],
) -> Result<(), PywardError> {
    if !deleted_paths.is_empty() {
        let mut del_stmt = tx.prepare("DELETE FROM file_cache WHERE file_path = ?1;")?;
        for path in deleted_paths {
            del_stmt.execute([path])?;
        }
    }

    if !updated_cache.is_empty() {
        let mut cache_stmt = tx.prepare(
            "INSERT OR REPLACE INTO file_cache(file_path, content_hash, module_id, is_package, raw_json) \
             VALUES (?1, ?2, ?3, ?4, ?5);",
        )?;
        for (file_path, content_hash, module_id, is_package, raw_json) in updated_cache {
            cache_stmt.execute(params![
                file_path,
                content_hash,
                module_id,
                is_package,
                raw_json
            ])?;
        }
    }

    for table in [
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
    ] {
        tx.execute_batch(&format!("DELETE FROM {table};"))?;
    }

    {
        let mut mod_stmt = tx.prepare(
            "INSERT INTO modules(id, file_path, is_package, content_hash, has_explicit_all, has_dynamic_all, has_main_guard) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7);",
        )?;
        for m in &workspace.modules {
            mod_stmt.execute(params![
                m.module_id,
                m.file_path,
                i64::from(m.is_package),
                m.content_hash,
                i64::from(m.has_explicit_all),
                i64::from(m.has_dynamic_all),
                i64::from(m.has_main_guard),
            ])?;
        }
    }

    let ordered_symbols = order_symbols_parent_first(&workspace.symbols);

    {
        let mut sym_stmt = tx.prepare(
            "INSERT INTO symbols(id, module_id, parent_symbol_id, name, kind, visibility, is_exported, is_async, return_annotation_expr, line, col, end_line, end_col) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13);",
        )?;
        for s in &ordered_symbols {
            sym_stmt.execute(params![
                s.id,
                s.module_id,
                s.parent_symbol_id,
                s.name,
                s.kind,
                s.visibility,
                i64::from(s.is_exported),
                i64::from(s.is_async),
                s.return_annotation_expr,
                i64::try_from(s.line).unwrap_or(0),
                i64::try_from(s.col).unwrap_or(0),
                i64::try_from(s.end_line).unwrap_or(0),
                i64::try_from(s.end_col).unwrap_or(0),
            ])?;
        }
    }

    {
        let mut imp_stmt = tx.prepare(
            "INSERT INTO imports(from_module_id, to_module_id, imported_name, alias, target_symbol_id, is_internal, is_type_checking, is_lazy, in_symbol_id, line, col) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11);",
        )?;
        for imp in &workspace.imports {
            imp_stmt.execute(params![
                imp.from_module_id,
                imp.to_module_id,
                imp.imported_name,
                imp.alias,
                imp.target_symbol_id,
                i64::from(imp.is_internal),
                i64::from(imp.is_type_checking),
                i64::from(imp.is_lazy),
                imp.in_symbol_id,
                i64::try_from(imp.line).unwrap_or(0),
                i64::try_from(imp.col).unwrap_or(0),
            ])?;
        }
    }

    {
        let mut rx_stmt = tx.prepare(
            "INSERT INTO reexports(exporting_module_id, exported_name, target_symbol_id, is_in_all, line, col) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6);",
        )?;
        for rx in &workspace.reexports {
            rx_stmt.execute(params![
                rx.exporting_module_id,
                rx.exported_name,
                rx.target_symbol_id,
                i64::from(rx.is_in_all),
                i64::try_from(rx.line).unwrap_or(0),
                i64::try_from(rx.col).unwrap_or(0),
            ])?;
        }
    }

    {
        let mut inh_stmt = tx.prepare(
            "INSERT INTO inherits(class_symbol_id, base_expr, base_symbol_id, position, line, col) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6);",
        )?;
        for inh in &workspace.inherits {
            inh_stmt.execute(params![
                inh.class_symbol_id,
                inh.base_expr,
                inh.base_symbol_id,
                i64::try_from(inh.position).unwrap_or(0),
                i64::try_from(inh.line).unwrap_or(0),
                i64::try_from(inh.col).unwrap_or(0),
            ])?;
        }
    }

    {
        let mut dec_stmt = tx.prepare(
            "INSERT INTO decorators(target_symbol_id, decorator_expr, resolved_symbol_id, root_name, attr_name, is_call, arg_summary_json, line, col) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9);",
        )?;
        for dec in &workspace.decorators {
            dec_stmt.execute(params![
                dec.target_symbol_id,
                dec.decorator_expr,
                dec.resolved_symbol_id,
                dec.root_name,
                dec.attr_name,
                i64::from(dec.is_call),
                dec.arg_summary_json,
                i64::try_from(dec.line).unwrap_or(0),
                i64::try_from(dec.col).unwrap_or(0),
            ])?;
        }
    }

    {
        let mut param_stmt = tx.prepare(
            "INSERT INTO parameters(symbol_id, name, position, kind, annotation_expr, annotation_symbol_id, default_expr, default_call_symbol_id, line, col) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10);",
        )?;
        for p in &workspace.parameters {
            param_stmt.execute(params![
                p.symbol_id,
                p.name,
                i64::try_from(p.position).unwrap_or(0),
                p.kind,
                p.annotation_expr,
                p.annotation_symbol_id,
                p.default_expr,
                p.default_call_symbol_id,
                i64::try_from(p.line).unwrap_or(0),
                i64::try_from(p.col).unwrap_or(0),
            ])?;
        }
    }

    {
        let mut ref_stmt = tx.prepare(
            "INSERT INTO refs(from_module_id, from_symbol_id, to_symbol_id, raw_expr, ref_kind, resolution_status, line, col) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8);",
        )?;
        for r in &workspace.refs {
            ref_stmt.execute(params![
                r.from_module_id,
                r.from_symbol_id,
                r.to_symbol_id,
                r.raw_expr,
                r.ref_kind,
                r.resolution_status,
                i64::try_from(r.line).unwrap_or(0),
                i64::try_from(r.col).unwrap_or(0),
            ])?;
        }
    }

    {
        let mut call_stmt = tx.prepare(
            "INSERT INTO call_sites(from_module_id, from_symbol_id, to_symbol_id, raw_expr, arg_count, pos_args_json, kwargs_json, in_loop, in_async, line, col) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11);",
        )?;
        for cs in &workspace.call_sites {
            call_stmt.execute(params![
                cs.from_module_id,
                cs.from_symbol_id,
                cs.to_symbol_id,
                cs.raw_expr,
                i64::try_from(cs.arg_count).unwrap_or(0),
                cs.pos_args_json,
                cs.kwargs_json,
                i64::from(cs.in_loop),
                i64::from(cs.in_async),
                i64::try_from(cs.line).unwrap_or(0),
                i64::try_from(cs.col).unwrap_or(0),
            ])?;
        }
    }

    {
        let mut dyn_stmt = tx.prepare(
            "INSERT INTO dynamic_escapes(module_id, symbol_id, kind, target_hint, line, col) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6);",
        )?;
        for d in &workspace.dynamic_escapes {
            dyn_stmt.execute(params![
                d.module_id,
                d.symbol_id,
                d.kind,
                d.target_hint,
                i64::try_from(d.line).unwrap_or(0),
                i64::try_from(d.col).unwrap_or(0),
            ])?;
        }
    }

    Ok(())
}

/// Index `root` into `db_path` (defaults to `<root>/.pyward/cache.sqlite`).
pub fn index_project(
    root: &Path,
    db_path: Option<&str>,
    source_roots: Option<&[PathBuf]>,
    force: bool,
) -> Result<IndexStats, PywardError> {
    let resolved_root = fs::canonicalize(root)?;
    let default_db = resolved_root.join(".pyward").join("cache.sqlite");
    let target_db = match db_path {
        Some(p) => p.to_owned(),
        None => default_db.to_string_lossy().into_owned(),
    };
    let mut store = FactStore::open(&target_db)?;
    store.index(&resolved_root, source_roots, force)
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    reason = "test fixtures unwrap setup and assertions"
)]
mod tests {
    use std::fs;

    use rusqlite::Connection;
    use tempfile::TempDir;

    use super::FactStore;
    use crate::schema::SCHEMA_VERSION;

    #[test]
    fn warm_cache_matches_cold_rebuild_and_evicts_deleted_files() {
        let dir = TempDir::new().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("pkg")).unwrap();
        fs::write(root.join("pkg/__init__.py"), "").unwrap();
        fs::write(root.join("pkg/a.py"), "def foo():\n    return 1\n").unwrap();
        fs::write(root.join("pkg/b.py"), "import pkg.a\n").unwrap();

        let db_path = root.join(".pyward/cache.sqlite");
        let db_str = db_path.to_string_lossy().into_owned();

        let mut store = FactStore::open(&db_str).unwrap();
        let cold = store.index(root, None, false).unwrap();
        assert_eq!(cold.total_files, 3);
        assert_eq!(cold.cache_hits, 0);
        assert_eq!(cold.cache_misses, 3);

        let warm = store.index(root, None, false).unwrap();
        assert_eq!(warm.total_files, 3);
        assert_eq!(warm.cache_hits, 3);
        assert_eq!(warm.cache_misses, 0);
        assert_eq!(warm.table_counts, cold.table_counts);

        let rebuilt = store.index(root, None, true).unwrap();
        assert_eq!(rebuilt.cache_hits, 0);
        assert_eq!(rebuilt.cache_misses, 3);
        assert_eq!(rebuilt.table_counts, cold.table_counts);

        fs::remove_file(root.join("pkg/b.py")).unwrap();
        let after_delete = store.index(root, None, false).unwrap();
        assert_eq!(after_delete.total_files, 2);
        assert_eq!(after_delete.deleted_files, 1);
        assert_eq!(after_delete.table_counts.get("modules").copied(), Some(2));
    }

    #[test]
    fn query_only_rejects_writes_and_recovers_after_error() {
        let mut store = FactStore::open(":memory:").unwrap();
        let err = store.query("DELETE FROM modules;").unwrap_err();
        assert!(
            err.to_string().contains("readonly") || err.to_string().contains("attempt to write")
        );

        // Verify PRAGMA query_only was restored to OFF so subsequent indexing works.
        let dir = TempDir::new().unwrap();
        fs::write(dir.path().join("mod_x.py"), "x = 1\n").unwrap();
        let stats = store.index(dir.path(), None, false).unwrap();
        assert_eq!(stats.table_counts.get("modules").copied(), Some(1));

        let (cols, rows) = store.query("SELECT id FROM modules ORDER BY id;").unwrap();
        assert_eq!(cols, vec!["id"]);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0][0], serde_json::json!("mod_x"));
    }

    #[test]
    fn migrates_v1_schema_to_v2() {
        let dir = TempDir::new().unwrap();
        let db_path = dir.path().join("cache.sqlite");
        {
            let conn = Connection::open(&db_path).unwrap();
            conn.execute_batch(
                "CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
                 INSERT INTO meta(key, value) VALUES ('schema_version', '1');
                 CREATE TABLE modules (id TEXT PRIMARY KEY);",
            )
            .unwrap();
        }
        let store = FactStore::open(db_path.to_str().unwrap()).unwrap();
        let (_, rows) = store
            .query("SELECT value FROM meta WHERE key = 'schema_version';")
            .unwrap();
        assert_eq!(rows[0][0], serde_json::json!(SCHEMA_VERSION.to_string()));
    }
}
