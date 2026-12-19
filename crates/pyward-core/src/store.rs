use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use rayon::prelude::*;
use rusqlite::types::ValueRef;
use rusqlite::{Connection, Transaction, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::discovery::{DiscoveredModule, discover_modules_with_excludes};
use crate::error::PywardError;
use crate::extractor::extract_file_facts;
use crate::models::{
    EntrypointMap, IndexStats, RawDynamicEscape, RawModuleFacts, RawSymbol, ResolvedCallSite,
    ResolvedDecorator, ResolvedImport, ResolvedInherit, ResolvedModule, ResolvedParameter,
    ResolvedReexport, ResolvedRef, ResolvedWorkspace, WorkspaceSlices,
};
use crate::resolver::resolve_workspace;
use crate::schema::{ALL_FACT_TABLES, FACT_INDEX_NAMES, FACT_INDEXES_SQL, init_db};

/// Default zstd compression level for `file_cache` and `workspace_cache` blobs.
const ZSTD_LEVEL: i32 = 3;

fn compress_blob(raw: &[u8]) -> Result<Vec<u8>, PywardError> {
    Ok(zstd::bulk::compress(raw, ZSTD_LEVEL)?)
}

fn decompress_blob(compressed: &[u8]) -> Result<Vec<u8>, PywardError> {
    Ok(zstd::stream::decode_all(compressed)?)
}

fn encode_raw_module(facts: &RawModuleFacts) -> Result<Vec<u8>, PywardError> {
    let raw = postcard::to_allocvec(facts)?;
    compress_blob(&raw)
}

fn decode_raw_module(blob: &[u8]) -> Result<RawModuleFacts, PywardError> {
    let raw = decompress_blob(blob)?;
    Ok(postcard::from_bytes(&raw)?)
}

struct StringInterner<'a> {
    indices: HashMap<&'a str, u32>,
    strings: Vec<&'a str>,
}

impl<'a> StringInterner<'a> {
    fn new() -> Self {
        Self {
            indices: HashMap::new(),
            strings: Vec::new(),
        }
    }

    fn intern(&mut self, s: &'a str) -> Result<u32, PywardError> {
        if let Some(&idx) = self.indices.get(s) {
            return Ok(idx);
        }
        let idx = u32::try_from(self.strings.len()).map_err(|_| {
            PywardError::SqlQuery("Cache string table exceeded u32::MAX entries".to_owned())
        })?;
        self.strings.push(s);
        self.indices.insert(s, idx);
        Ok(idx)
    }

    fn intern_opt(&mut self, s: Option<&'a str>) -> Result<Option<u32>, PywardError> {
        s.map(|val| self.intern(val)).transpose()
    }
}

fn lookup_str(table: &[String], idx: u32) -> Result<String, PywardError> {
    table
        .get(idx as usize)
        .cloned()
        .ok_or_else(|| PywardError::SqlQuery(format!("Corrupt cache string index {idx}")))
}

fn lookup_opt(table: &[String], idx: Option<u32>) -> Result<Option<String>, PywardError> {
    idx.map(|i| lookup_str(table, i)).transpose()
}

#[derive(Serialize)]
struct CachedWorkspaceCoreRef<'a> {
    modules: &'a [ResolvedModule],
    symbols: &'a [RawSymbol],
    imports: &'a [ResolvedImport],
    reexports: &'a [ResolvedReexport],
    inherits: &'a [ResolvedInherit],
    decorators: &'a [ResolvedDecorator],
    dynamic_escapes: &'a [RawDynamicEscape],
}

#[derive(Deserialize)]
struct CachedWorkspaceCore {
    modules: Vec<ResolvedModule>,
    symbols: Vec<RawSymbol>,
    imports: Vec<ResolvedImport>,
    reexports: Vec<ResolvedReexport>,
    inherits: Vec<ResolvedInherit>,
    decorators: Vec<ResolvedDecorator>,
    dynamic_escapes: Vec<RawDynamicEscape>,
}

#[derive(Serialize, Deserialize)]
struct CachedRefRow {
    from_module_id: u32,
    from_symbol_id: u32,
    to_symbol_id: Option<u32>,
    raw_expr: u32,
    ref_kind: u32,
    resolution_status: u32,
    line: usize,
    col: usize,
}

#[derive(Serialize)]
struct CachedRefsBlobRef<'a> {
    strings: Vec<&'a str>,
    rows: Vec<CachedRefRow>,
}

#[derive(Deserialize)]
struct CachedRefsBlob {
    strings: Vec<String>,
    rows: Vec<CachedRefRow>,
}

#[derive(Serialize, Deserialize)]
struct CachedParameterRow {
    symbol_id: u32,
    name: u32,
    position: usize,
    kind: u32,
    annotation_expr: Option<u32>,
    annotation_symbol_id: Option<u32>,
    default_expr: Option<u32>,
    default_call_symbol_id: Option<u32>,
    line: usize,
    col: usize,
}

#[derive(Serialize)]
struct CachedParametersBlobRef<'a> {
    strings: Vec<&'a str>,
    rows: Vec<CachedParameterRow>,
}

#[derive(Deserialize)]
struct CachedParametersBlob {
    strings: Vec<String>,
    rows: Vec<CachedParameterRow>,
}

#[derive(Serialize, Deserialize)]
struct CachedCallSiteRow {
    from_module_id: u32,
    from_symbol_id: u32,
    to_symbol_id: Option<u32>,
    raw_expr: u32,
    arg_count: usize,
    pos_args_json: u32,
    kwargs_json: u32,
    in_loop: bool,
    in_async: bool,
    line: usize,
    col: usize,
}

#[derive(Serialize)]
struct CachedCallSitesBlobRef<'a> {
    strings: Vec<&'a str>,
    rows: Vec<CachedCallSiteRow>,
}

#[derive(Deserialize)]
struct CachedCallSitesBlob {
    strings: Vec<String>,
    rows: Vec<CachedCallSiteRow>,
}

struct WorkspaceCacheBlobs {
    core: Vec<u8>,
    refs: Vec<u8>,
    parameters: Vec<u8>,
    call_sites: Vec<u8>,
}

fn encode_core_blob(workspace: &ResolvedWorkspace) -> Result<Vec<u8>, PywardError> {
    let payload = CachedWorkspaceCoreRef {
        modules: &workspace.modules,
        symbols: &workspace.symbols,
        imports: &workspace.imports,
        reexports: &workspace.reexports,
        inherits: &workspace.inherits,
        decorators: &workspace.decorators,
        dynamic_escapes: &workspace.dynamic_escapes,
    };
    let raw = postcard::to_allocvec(&payload)?;
    compress_blob(&raw)
}

fn decode_core_blob(blob: &[u8]) -> Result<ResolvedWorkspace, PywardError> {
    let raw = decompress_blob(blob)?;
    let core: CachedWorkspaceCore = postcard::from_bytes(&raw)?;
    Ok(ResolvedWorkspace {
        modules: core.modules,
        symbols: core.symbols,
        imports: core.imports,
        reexports: core.reexports,
        inherits: core.inherits,
        decorators: core.decorators,
        parameters: Vec::new(),
        refs: Vec::new(),
        call_sites: Vec::new(),
        dynamic_escapes: core.dynamic_escapes,
    })
}

fn encode_refs_blob(refs: &[ResolvedRef]) -> Result<Vec<u8>, PywardError> {
    let mut interner = StringInterner::new();
    let mut rows = Vec::with_capacity(refs.len());
    for r in refs {
        rows.push(CachedRefRow {
            from_module_id: interner.intern(&r.from_module_id)?,
            from_symbol_id: interner.intern(&r.from_symbol_id)?,
            to_symbol_id: interner.intern_opt(r.to_symbol_id.as_deref())?,
            raw_expr: interner.intern(&r.raw_expr)?,
            ref_kind: interner.intern(&r.ref_kind)?,
            resolution_status: interner.intern(&r.resolution_status)?,
            line: r.line,
            col: r.col,
        });
    }
    let payload = CachedRefsBlobRef {
        strings: interner.strings,
        rows,
    };
    let raw = postcard::to_allocvec(&payload)?;
    compress_blob(&raw)
}

fn decode_refs_blob(blob: &[u8]) -> Result<Vec<ResolvedRef>, PywardError> {
    let raw = decompress_blob(blob)?;
    let decoded: CachedRefsBlob = postcard::from_bytes(&raw)?;
    let mut out = Vec::with_capacity(decoded.rows.len());
    for r in decoded.rows {
        out.push(ResolvedRef {
            from_module_id: lookup_str(&decoded.strings, r.from_module_id)?,
            from_symbol_id: lookup_str(&decoded.strings, r.from_symbol_id)?,
            to_symbol_id: lookup_opt(&decoded.strings, r.to_symbol_id)?,
            raw_expr: lookup_str(&decoded.strings, r.raw_expr)?,
            ref_kind: lookup_str(&decoded.strings, r.ref_kind)?,
            resolution_status: lookup_str(&decoded.strings, r.resolution_status)?,
            line: r.line,
            col: r.col,
        });
    }
    Ok(out)
}

fn encode_parameters_blob(parameters: &[ResolvedParameter]) -> Result<Vec<u8>, PywardError> {
    let mut interner = StringInterner::new();
    let mut rows = Vec::with_capacity(parameters.len());
    for p in parameters {
        rows.push(CachedParameterRow {
            symbol_id: interner.intern(&p.symbol_id)?,
            name: interner.intern(&p.name)?,
            position: p.position,
            kind: interner.intern(&p.kind)?,
            annotation_expr: interner.intern_opt(p.annotation_expr.as_deref())?,
            annotation_symbol_id: interner.intern_opt(p.annotation_symbol_id.as_deref())?,
            default_expr: interner.intern_opt(p.default_expr.as_deref())?,
            default_call_symbol_id: interner.intern_opt(p.default_call_symbol_id.as_deref())?,
            line: p.line,
            col: p.col,
        });
    }
    let payload = CachedParametersBlobRef {
        strings: interner.strings,
        rows,
    };
    let raw = postcard::to_allocvec(&payload)?;
    compress_blob(&raw)
}

fn decode_parameters_blob(blob: &[u8]) -> Result<Vec<ResolvedParameter>, PywardError> {
    let raw = decompress_blob(blob)?;
    let decoded: CachedParametersBlob = postcard::from_bytes(&raw)?;
    let mut out = Vec::with_capacity(decoded.rows.len());
    for p in decoded.rows {
        out.push(ResolvedParameter {
            symbol_id: lookup_str(&decoded.strings, p.symbol_id)?,
            name: lookup_str(&decoded.strings, p.name)?,
            position: p.position,
            kind: lookup_str(&decoded.strings, p.kind)?,
            annotation_expr: lookup_opt(&decoded.strings, p.annotation_expr)?,
            annotation_symbol_id: lookup_opt(&decoded.strings, p.annotation_symbol_id)?,
            default_expr: lookup_opt(&decoded.strings, p.default_expr)?,
            default_call_symbol_id: lookup_opt(&decoded.strings, p.default_call_symbol_id)?,
            line: p.line,
            col: p.col,
        });
    }
    Ok(out)
}

fn encode_call_sites_blob(call_sites: &[ResolvedCallSite]) -> Result<Vec<u8>, PywardError> {
    let mut interner = StringInterner::new();
    let mut rows = Vec::with_capacity(call_sites.len());
    for cs in call_sites {
        rows.push(CachedCallSiteRow {
            from_module_id: interner.intern(&cs.from_module_id)?,
            from_symbol_id: interner.intern(&cs.from_symbol_id)?,
            to_symbol_id: interner.intern_opt(cs.to_symbol_id.as_deref())?,
            raw_expr: interner.intern(&cs.raw_expr)?,
            arg_count: cs.arg_count,
            pos_args_json: interner.intern(&cs.pos_args_json)?,
            kwargs_json: interner.intern(&cs.kwargs_json)?,
            in_loop: cs.in_loop,
            in_async: cs.in_async,
            line: cs.line,
            col: cs.col,
        });
    }
    let payload = CachedCallSitesBlobRef {
        strings: interner.strings,
        rows,
    };
    let raw = postcard::to_allocvec(&payload)?;
    compress_blob(&raw)
}

fn decode_call_sites_blob(blob: &[u8]) -> Result<Vec<ResolvedCallSite>, PywardError> {
    let raw = decompress_blob(blob)?;
    let decoded: CachedCallSitesBlob = postcard::from_bytes(&raw)?;
    let mut out = Vec::with_capacity(decoded.rows.len());
    for cs in decoded.rows {
        out.push(ResolvedCallSite {
            from_module_id: lookup_str(&decoded.strings, cs.from_module_id)?,
            from_symbol_id: lookup_str(&decoded.strings, cs.from_symbol_id)?,
            to_symbol_id: lookup_opt(&decoded.strings, cs.to_symbol_id)?,
            raw_expr: lookup_str(&decoded.strings, cs.raw_expr)?,
            arg_count: cs.arg_count,
            pos_args_json: lookup_str(&decoded.strings, cs.pos_args_json)?,
            kwargs_json: lookup_str(&decoded.strings, cs.kwargs_json)?,
            in_loop: cs.in_loop,
            in_async: cs.in_async,
            line: cs.line,
            col: cs.col,
        });
    }
    Ok(out)
}

fn encode_workspace_blobs(
    workspace: &ResolvedWorkspace,
) -> Result<WorkspaceCacheBlobs, PywardError> {
    let (core_res, (refs_res, (params_res, calls_res))) = rayon::join(
        || encode_core_blob(workspace),
        || {
            rayon::join(
                || encode_refs_blob(&workspace.refs),
                || {
                    rayon::join(
                        || encode_parameters_blob(&workspace.parameters),
                        || encode_call_sites_blob(&workspace.call_sites),
                    )
                },
            )
        },
    );
    Ok(WorkspaceCacheBlobs {
        core: core_res?,
        refs: refs_res?,
        parameters: params_res?,
        call_sites: calls_res?,
    })
}

/// Configuration controlling indexing persistence and statistics behavior.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexOptions {
    pub force: bool,
    pub materialize_sqlite: bool,
    pub compute_stats: bool,
    pub excludes: Vec<String>,
    pub load_slices: WorkspaceSlices,
}

impl Default for IndexOptions {
    fn default() -> Self {
        Self {
            force: false,
            materialize_sqlite: false,
            compute_stats: false,
            excludes: Vec::new(),
            load_slices: WorkspaceSlices::ALL,
        }
    }
}

impl IndexOptions {
    /// Index, materialize all SQLite fact tables, and compute table statistics.
    pub fn full(force: bool) -> Self {
        Self {
            force,
            materialize_sqlite: true,
            compute_stats: true,
            excludes: Vec::new(),
            load_slices: WorkspaceSlices::ALL,
        }
    }

    /// Index into memory and binary cache without writing SQLite fact tables.
    pub fn in_memory(force: bool) -> Self {
        Self {
            force,
            materialize_sqlite: false,
            compute_stats: false,
            excludes: Vec::new(),
            load_slices: WorkspaceSlices::ALL,
        }
    }

    /// Attach additional discovery exclude glob patterns.
    #[must_use]
    pub fn with_excludes(mut self, excludes: Vec<String>) -> Self {
        self.excludes = excludes;
        self
    }

    /// Restrict warm-cache deserialization to the requested heavy workspace slices.
    #[must_use]
    pub fn with_slices(mut self, slices: WorkspaceSlices) -> Self {
        self.load_slices = slices;
        self
    }
}

struct QueryOnlyGuard<'a>(&'a Connection);

impl Drop for QueryOnlyGuard<'_> {
    fn drop(&mut self) {
        let _ = self.0.execute_batch("PRAGMA query_only = OFF;");
    }
}

struct ForeignKeysDisabledGuard<'a>(&'a mut Connection);

impl<'a> ForeignKeysDisabledGuard<'a> {
    fn new(conn: &'a mut Connection) -> Result<Self, PywardError> {
        conn.execute_batch("PRAGMA foreign_keys = OFF;")?;
        Ok(Self(conn))
    }

    fn transaction(&mut self) -> Result<Transaction<'_>, rusqlite::Error> {
        self.0.transaction()
    }
}

impl Drop for ForeignKeysDisabledGuard<'_> {
    fn drop(&mut self) {
        let _ = self.0.execute_batch("PRAGMA foreign_keys = ON;");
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

fn compute_workspace_fingerprint(entries: &[(&str, &str, &str, bool)]) -> String {
    let mut sorted: Vec<(&str, &str, &str, bool)> = entries.to_vec();
    sorted.sort_unstable_by(|a, b| a.0.cmp(b.0));

    let mut hasher = Sha256::new();
    for (file_path, content_hash, module_id, is_package) in sorted {
        hasher.update(file_path.as_bytes());
        hasher.update(b"\0");
        hasher.update(content_hash.as_bytes());
        hasher.update(b"\0");
        hasher.update(module_id.as_bytes());
        hasher.update(b"\0");
        hasher.update([u8::from(is_package)]);
        hasher.update(b"\n");
    }
    let digest = hasher.finalize();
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

type ExtractedMiss =
    Result<Option<(RawModuleFacts, Vec<u8>)>, (String, String, String, bool, String)>;
type CacheWriteRow = (String, String, String, i64, Vec<u8>);
type ParseErrorWriteRow = (String, String, String, i64, String);

struct CachedFileMeta {
    content_hash: String,
    module_id: String,
    is_package: bool,
}

struct CachedParseErrorMeta {
    content_hash: String,
    module_id: String,
    is_package: bool,
    error_msg: String,
}

enum ScannedFile {
    CacheHit {
        module: DiscoveredModule,
        content_hash: String,
    },
    CachedParseError {
        message: String,
    },
    CacheMiss {
        module: DiscoveredModule,
        content_hash: String,
        source: String,
    },
    Error {
        file_path: String,
        content_hash: Option<String>,
        module_id: String,
        is_package: bool,
        message: String,
        was_cached: bool,
        was_cached_error: bool,
    },
}

fn compute_in_memory_table_counts(
    workspace: &ResolvedWorkspace,
    entrypoints: &EntrypointMap,
) -> BTreeMap<String, usize> {
    let mut counts = BTreeMap::new();
    counts.insert("modules".to_owned(), workspace.modules.len());
    counts.insert("symbols".to_owned(), workspace.symbols.len());
    counts.insert("imports".to_owned(), workspace.imports.len());
    counts.insert("reexports".to_owned(), workspace.reexports.len());
    counts.insert("inherits".to_owned(), workspace.inherits.len());
    counts.insert("decorators".to_owned(), workspace.decorators.len());
    counts.insert("parameters".to_owned(), workspace.parameters.len());
    counts.insert("refs".to_owned(), workspace.refs.len());
    counts.insert("call_sites".to_owned(), workspace.call_sites.len());
    counts.insert(
        "dynamic_escapes".to_owned(),
        workspace.dynamic_escapes.len(),
    );
    counts.insert("entrypoints".to_owned(), entrypoints.len());
    counts
}

fn compute_in_memory_ref_status_counts(workspace: &ResolvedWorkspace) -> BTreeMap<String, usize> {
    let mut counts = BTreeMap::new();
    for key in ["resolved", "external", "dynamic", "unresolved"] {
        counts.insert(key.to_owned(), 0);
    }
    for r in &workspace.refs {
        *counts.entry(r.resolution_status.clone()).or_insert(0) += 1;
    }
    counts
}

/// Manages persistence, zstd-compressed binary `postcard` caching, and in-memory evaluation state.
pub struct FactStore {
    conn: Connection,
    db_path_str: String,
    workspace: Option<ResolvedWorkspace>,
    loaded_slices: WorkspaceSlices,
    workspace_fp: Option<String>,
    entrypoints: EntrypointMap,
    sqlite_facts_stale: bool,
    sqlite_entrypoints_stale: bool,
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
            workspace: None,
            loaded_slices: WorkspaceSlices::NONE,
            workspace_fp: None,
            entrypoints: EntrypointMap::new(),
            sqlite_facts_stale: false,
            sqlite_entrypoints_stale: false,
        })
    }

    pub fn db_path(&self) -> &str {
        &self.db_path_str
    }

    fn is_in_memory(&self) -> bool {
        self.db_path_str == ":memory:"
    }

    /// Borrow the currently indexed in-memory workspace, if any.
    pub fn workspace(&self) -> Option<&ResolvedWorkspace> {
        self.workspace.as_ref()
    }

    /// Return which optional heavy slices are currently loaded in memory.
    pub fn loaded_slices(&self) -> WorkspaceSlices {
        self.loaded_slices
    }

    fn load_missing_slices(&mut self, needed: WorkspaceSlices) -> Result<(), PywardError> {
        let missing = self.loaded_slices.missing(needed);
        if missing.refs || missing.parameters || missing.call_sites {
            let mut cols = Vec::with_capacity(3);
            if missing.refs {
                cols.push("refs_blob");
            }
            if missing.parameters {
                cols.push("parameters_blob");
            }
            if missing.call_sites {
                cols.push("call_sites_blob");
            }
            let sql = format!(
                "SELECT {} FROM workspace_cache WHERE id = 1;",
                cols.join(", ")
            );
            let raw_blobs: Vec<Vec<u8>> = self.conn.query_row(&sql, [], |row| {
                let mut out = Vec::with_capacity(cols.len());
                for idx in 0..cols.len() {
                    out.push(row.get::<_, Vec<u8>>(idx)?);
                }
                Ok(out)
            })?;

            let mut iter = raw_blobs.into_iter();
            let refs_blob = if missing.refs { iter.next() } else { None };
            let params_blob = if missing.parameters {
                iter.next()
            } else {
                None
            };
            let calls_blob = if missing.call_sites {
                iter.next()
            } else {
                None
            };

            let (refs_res, (params_res, calls_res)) = rayon::join(
                || refs_blob.as_deref().map(decode_refs_blob).transpose(),
                || {
                    rayon::join(
                        || {
                            params_blob
                                .as_deref()
                                .map(decode_parameters_blob)
                                .transpose()
                        },
                        || {
                            calls_blob
                                .as_deref()
                                .map(decode_call_sites_blob)
                                .transpose()
                        },
                    )
                },
            );

            let refs = refs_res?;
            let parameters = params_res?;
            let call_sites = calls_res?;

            if let Some(ws) = self.workspace.as_mut() {
                if let Some(r) = refs {
                    ws.refs = r;
                    self.loaded_slices.refs = true;
                }
                if let Some(p) = parameters {
                    ws.parameters = p;
                    self.loaded_slices.parameters = true;
                }
                if let Some(c) = call_sites {
                    ws.call_sites = c;
                    self.loaded_slices.call_sites = true;
                }
            }
        }
        Ok(())
    }

    fn try_load_workspace_from_cache(
        &self,
        expected_fp: Option<&str>,
        slices: WorkspaceSlices,
    ) -> Result<Option<(String, ResolvedWorkspace)>, PywardError> {
        struct RawWorkspaceRow {
            fp: String,
            core_blob: Vec<u8>,
            refs_blob: Option<Vec<u8>>,
            params_blob: Option<Vec<u8>>,
            calls_blob: Option<Vec<u8>>,
        }

        let mut cols = vec!["workspace_fp", "core_blob"];
        if slices.refs {
            cols.push("refs_blob");
        }
        if slices.parameters {
            cols.push("parameters_blob");
        }
        if slices.call_sites {
            cols.push("call_sites_blob");
        }

        let (sql, query_fp) = if let Some(fp) = expected_fp {
            (
                format!(
                    "SELECT {} FROM workspace_cache WHERE id = 1 AND workspace_fp = ?1;",
                    cols.join(", ")
                ),
                Some(fp),
            )
        } else {
            (
                format!(
                    "SELECT {} FROM workspace_cache WHERE id = 1;",
                    cols.join(", ")
                ),
                None,
            )
        };

        let map_row = |row: &rusqlite::Row<'_>| -> rusqlite::Result<RawWorkspaceRow> {
            let mut idx = 2usize;
            let fp: String = row.get(0)?;
            let core_blob: Vec<u8> = row.get(1)?;
            let refs_blob = if slices.refs {
                let v: Vec<u8> = row.get(idx)?;
                idx += 1;
                Some(v)
            } else {
                None
            };
            let params_blob = if slices.parameters {
                let v: Vec<u8> = row.get(idx)?;
                idx += 1;
                Some(v)
            } else {
                None
            };
            let calls_blob = if slices.call_sites {
                let v: Vec<u8> = row.get(idx)?;
                Some(v)
            } else {
                None
            };
            Ok(RawWorkspaceRow {
                fp,
                core_blob,
                refs_blob,
                params_blob,
                calls_blob,
            })
        };

        let row_res = if let Some(fp) = query_fp {
            self.conn.query_row(&sql, [fp], map_row)
        } else {
            self.conn.query_row(&sql, [], map_row)
        };

        let Ok(raw) = row_res else {
            return Ok(None);
        };

        let (core_res, (refs_res, (params_res, calls_res))) = rayon::join(
            || decode_core_blob(&raw.core_blob),
            || {
                rayon::join(
                    || raw.refs_blob.as_deref().map(decode_refs_blob).transpose(),
                    || {
                        rayon::join(
                            || {
                                raw.params_blob
                                    .as_deref()
                                    .map(decode_parameters_blob)
                                    .transpose()
                            },
                            || {
                                raw.calls_blob
                                    .as_deref()
                                    .map(decode_call_sites_blob)
                                    .transpose()
                            },
                        )
                    },
                )
            },
        );

        let mut ws = core_res?;
        if let Some(r) = refs_res? {
            ws.refs = r;
        }
        if let Some(p) = params_res? {
            ws.parameters = p;
        }
        if let Some(c) = calls_res? {
            ws.call_sites = c;
        }
        Ok(Some((raw.fp, ws)))
    }

    /// Borrow the currently indexed workspace, loading all slices from `workspace_cache` if needed.
    pub fn workspace_or_load(&mut self) -> Result<&ResolvedWorkspace, PywardError> {
        self.workspace_or_load_slices(WorkspaceSlices::ALL)
    }

    /// Borrow the currently indexed workspace, lazily loading only the requested slices.
    pub fn workspace_or_load_slices(
        &mut self,
        needed: WorkspaceSlices,
    ) -> Result<&ResolvedWorkspace, PywardError> {
        if self.workspace.is_none() {
            if let Some((fp, ws)) = self.try_load_workspace_from_cache(None, needed)? {
                let sqlite_fp: Option<String> = self
                    .conn
                    .query_row(
                        "SELECT value FROM meta WHERE key = 'sqlite_workspace_fp';",
                        [],
                        |row| row.get(0),
                    )
                    .ok();
                self.sqlite_facts_stale = sqlite_fp.as_deref() != Some(fp.as_str());
                if !self.sqlite_facts_stale {
                    self.entrypoints = self.load_entrypoints_from_sqlite()?;
                    self.sqlite_entrypoints_stale = false;
                }
                self.workspace = Some(ws);
                self.loaded_slices = needed;
                self.workspace_fp = Some(fp);
            }
        } else {
            self.load_missing_slices(needed)?;
        }
        self.workspace.as_ref().ok_or_else(|| {
            PywardError::SqlQuery("Workspace not indexed; call FactStore::index first.".to_owned())
        })
    }

    /// Borrow the in-memory derived entry-point map.
    pub fn entrypoints(&self) -> &EntrypointMap {
        &self.entrypoints
    }

    pub(crate) fn update_entrypoints(
        &mut self,
        requested_packs: &[String],
        detected: EntrypointMap,
    ) -> Result<usize, PywardError> {
        let requested_set: BTreeSet<&str> = requested_packs.iter().map(String::as_str).collect();
        self.entrypoints
            .retain(|(_, pack), _| !requested_set.contains(pack.as_str()));
        let inserted_count = detected.len();
        self.entrypoints.extend(detected);

        if self.sqlite_facts_stale {
            self.sqlite_entrypoints_stale = true;
        } else {
            let tx = self.conn.transaction()?;
            {
                let mut del_stmt = tx.prepare("DELETE FROM entrypoints WHERE pack = ?1;")?;
                for pack in requested_packs {
                    del_stmt.execute([pack])?;
                }
            }
            {
                let mut ins_stmt = tx.prepare(
                    "INSERT OR REPLACE INTO entrypoints(symbol_id, reason, pack) VALUES (?1, ?2, ?3);",
                )?;
                for ((sid, pack), reason) in &self.entrypoints {
                    if requested_set.contains(pack.as_str()) {
                        ins_stmt.execute(params![sid, reason, pack])?;
                    }
                }
            }
            tx.commit()?;
            self.sqlite_entrypoints_stale = false;
        }

        Ok(inserted_count)
    }

    /// Materialize the Schema v2 fact tables and entrypoints into SQLite if stale.
    pub fn ensure_sqlite_materialized(&mut self) -> Result<(), PywardError> {
        if self.sqlite_facts_stale {
            if self.workspace.is_none() {
                return Ok(());
            }
            self.load_missing_slices(WorkspaceSlices::ALL)?;
            let Some(workspace) = self.workspace.as_ref() else {
                return Ok(());
            };
            let fp = self.workspace_fp.as_deref().unwrap_or("");
            let drop_indexes = workspace.symbols.len() + workspace.refs.len() > 2_000;
            {
                let mut fk_guard = ForeignKeysDisabledGuard::new(&mut self.conn)?;
                let tx = fk_guard.transaction()?;
                if drop_indexes {
                    for idx in FACT_INDEX_NAMES {
                        tx.execute_batch(&format!("DROP INDEX IF EXISTS {idx};"))?;
                    }
                }
                write_workspace_facts(&tx, workspace)?;
                if drop_indexes {
                    tx.execute_batch(FACT_INDEXES_SQL)?;
                }
                tx.execute(
                    "INSERT OR REPLACE INTO meta(key, value) VALUES ('sqlite_workspace_fp', ?1);",
                    [fp],
                )?;
                tx.commit()?;
            }
            self.sqlite_facts_stale = false;
            if !self.entrypoints.is_empty() {
                self.sqlite_entrypoints_stale = true;
            }
        }

        if self.sqlite_entrypoints_stale {
            let tx = self.conn.transaction()?;
            tx.execute("DELETE FROM entrypoints;", [])?;
            {
                let mut ins_stmt = tx.prepare(
                    "INSERT OR REPLACE INTO entrypoints(symbol_id, reason, pack) VALUES (?1, ?2, ?3);",
                )?;
                for ((sid, pack), reason) in &self.entrypoints {
                    ins_stmt.execute(params![sid, reason, pack])?;
                }
            }
            tx.commit()?;
            self.sqlite_entrypoints_stale = false;
        }

        Ok(())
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
        let columns: Vec<String> = stmt.column_names().map(ToOwned::to_owned).collect();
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

    /// Incrementally extract, cross-link, and persist workspace facts (full SQLite + stats).
    pub fn index(
        &mut self,
        root: &Path,
        source_roots: Option<&[PathBuf]>,
        force: bool,
    ) -> Result<IndexStats, PywardError> {
        self.index_with_options(root, source_roots, IndexOptions::full(force))
    }

    /// Incrementally extract and cross-link workspace facts with configurable persistence.
    #[allow(
        clippy::needless_pass_by_value,
        reason = "Preserves existing public pass-by-value IndexOptions API"
    )]
    pub fn index_with_options(
        &mut self,
        root: &Path,
        source_roots: Option<&[PathBuf]>,
        opts: IndexOptions,
    ) -> Result<IndexStats, PywardError> {
        let started = Instant::now();
        let discovered = discover_modules_with_excludes(root, source_roots, &opts.excludes)?;

        let mut cached_meta: HashMap<String, CachedFileMeta> = HashMap::new();
        let mut cached_error_meta: HashMap<String, CachedParseErrorMeta> = HashMap::new();
        if opts.force {
            let tx = self.conn.transaction()?;
            tx.execute("DELETE FROM file_cache;", [])?;
            tx.execute("DELETE FROM parse_error_cache;", [])?;
            tx.execute("DELETE FROM workspace_cache;", [])?;
            tx.execute("DELETE FROM meta WHERE key = 'sqlite_workspace_fp';", [])?;
            tx.commit()?;
        } else {
            let mut stmt = self.conn.prepare(
                "SELECT file_path, content_hash, module_id, is_package FROM file_cache;",
            )?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                let file_path: String = row.get(0)?;
                let content_hash: String = row.get(1)?;
                let module_id: String = row.get(2)?;
                let is_pkg_int: i64 = row.get(3)?;
                cached_meta.insert(
                    file_path,
                    CachedFileMeta {
                        content_hash,
                        module_id,
                        is_package: is_pkg_int != 0,
                    },
                );
            }

            let mut err_stmt = self.conn.prepare(
                "SELECT file_path, content_hash, module_id, is_package, error_msg FROM parse_error_cache;",
            )?;
            let mut err_rows = err_stmt.query([])?;
            while let Some(row) = err_rows.next()? {
                let file_path: String = row.get(0)?;
                let content_hash: String = row.get(1)?;
                let module_id: String = row.get(2)?;
                let is_pkg_int: i64 = row.get(3)?;
                let error_msg: String = row.get(4)?;
                cached_error_meta.insert(
                    file_path,
                    CachedParseErrorMeta {
                        content_hash,
                        module_id,
                        is_package: is_pkg_int != 0,
                        error_msg,
                    },
                );
            }
        }

        let discovered_paths: BTreeSet<&str> =
            discovered.iter().map(|m| m.file_path.as_str()).collect();
        let mut deleted_paths: Vec<String> = cached_meta
            .keys()
            .filter(|path| !discovered_paths.contains(path.as_str()))
            .cloned()
            .collect();
        let mut deleted_error_paths: Vec<String> = cached_error_meta
            .keys()
            .filter(|path| !discovered_paths.contains(path.as_str()))
            .cloned()
            .collect();

        let scanned: Vec<ScannedFile> = discovered
            .par_iter()
            .map(|mod_info| {
                let raw_bytes = match fs::read(&mod_info.abs_path) {
                    Ok(bytes) => bytes,
                    Err(exc) => {
                        return ScannedFile::Error {
                            file_path: mod_info.file_path.clone(),
                            content_hash: None,
                            module_id: mod_info.module_id.clone(),
                            is_package: mod_info.is_package,
                            message: format!("{}: {exc}", mod_info.file_path),
                            was_cached: cached_meta.contains_key(&mod_info.file_path),
                            was_cached_error: cached_error_meta.contains_key(&mod_info.file_path),
                        };
                    }
                };
                let content_hash = sha256_hex(&raw_bytes);
                if let Some(meta) = cached_meta.get(&mod_info.file_path)
                    && meta.content_hash == content_hash
                    && meta.module_id == mod_info.module_id
                    && meta.is_package == mod_info.is_package
                {
                    return ScannedFile::CacheHit {
                        module: mod_info.clone(),
                        content_hash,
                    };
                }
                if let Some(err_meta) = cached_error_meta.get(&mod_info.file_path)
                    && err_meta.content_hash == content_hash
                    && err_meta.module_id == mod_info.module_id
                    && err_meta.is_package == mod_info.is_package
                {
                    return ScannedFile::CachedParseError {
                        message: err_meta.error_msg.clone(),
                    };
                }
                match String::from_utf8(raw_bytes) {
                    Ok(source) => ScannedFile::CacheMiss {
                        module: mod_info.clone(),
                        content_hash,
                        source,
                    },
                    Err(exc) => ScannedFile::Error {
                        file_path: mod_info.file_path.clone(),
                        content_hash: Some(content_hash),
                        module_id: mod_info.module_id.clone(),
                        is_package: mod_info.is_package,
                        message: format!("{}: {exc}", mod_info.file_path),
                        was_cached: cached_meta.contains_key(&mod_info.file_path),
                        was_cached_error: cached_error_meta.contains_key(&mod_info.file_path),
                    },
                }
            })
            .collect();

        let mut cache_hits = 0usize;
        let mut cache_misses = 0usize;
        let mut parse_errors = Vec::new();
        let mut fp_entries: Vec<(&str, &str, &str, bool)> = Vec::with_capacity(scanned.len());
        let mut updated_parse_errors: Vec<ParseErrorWriteRow> = Vec::new();

        for item in &scanned {
            match item {
                ScannedFile::CacheHit {
                    module,
                    content_hash,
                } => {
                    cache_hits += 1;
                    fp_entries.push((
                        module.file_path.as_str(),
                        content_hash.as_str(),
                        module.module_id.as_str(),
                        module.is_package,
                    ));
                }
                ScannedFile::CachedParseError { message, .. } => {
                    cache_hits += 1;
                    parse_errors.push(message.clone());
                }
                ScannedFile::CacheMiss {
                    module,
                    content_hash,
                    ..
                } => {
                    cache_misses += 1;
                    fp_entries.push((
                        module.file_path.as_str(),
                        content_hash.as_str(),
                        module.module_id.as_str(),
                        module.is_package,
                    ));
                }
                ScannedFile::Error {
                    file_path,
                    content_hash,
                    module_id,
                    is_package,
                    message,
                    was_cached,
                    was_cached_error,
                } => {
                    cache_misses += 1;
                    parse_errors.push(message.clone());
                    if *was_cached {
                        deleted_paths.push(file_path.clone());
                    }
                    if let Some(hash) = content_hash {
                        updated_parse_errors.push((
                            file_path.clone(),
                            hash.clone(),
                            module_id.clone(),
                            i64::from(*is_package),
                            message.clone(),
                        ));
                    } else if *was_cached_error {
                        deleted_error_paths.push(file_path.clone());
                    }
                }
            }
        }
        deleted_paths.sort();

        let workspace_fp = compute_workspace_fingerprint(&fp_entries);
        let warm_unchanged = !opts.force && cache_misses == 0 && deleted_paths.is_empty();
        let effective_slices = if opts.compute_stats || opts.materialize_sqlite {
            WorkspaceSlices::ALL
        } else {
            opts.load_slices
        };

        if warm_unchanged {
            if !deleted_error_paths.is_empty() && !self.is_in_memory() {
                let tx = self.conn.transaction()?;
                let mut del_err =
                    tx.prepare("DELETE FROM parse_error_cache WHERE file_path = ?1;")?;
                for path in &deleted_error_paths {
                    del_err.execute([path])?;
                }
                drop(del_err);
                tx.commit()?;
            }
            let mut loaded_from_disk = false;
            if self.workspace.is_none() || self.workspace_fp.as_deref() != Some(&workspace_fp) {
                if let Ok(Some((_, ws))) =
                    self.try_load_workspace_from_cache(Some(&workspace_fp), effective_slices)
                {
                    self.workspace = Some(ws);
                    self.loaded_slices = effective_slices;
                    self.workspace_fp = Some(workspace_fp.clone());
                    loaded_from_disk = true;
                } else {
                    let hit_paths: BTreeSet<&str> = scanned
                        .iter()
                        .filter_map(|s| match s {
                            ScannedFile::CacheHit { module, .. } => Some(module.file_path.as_str()),
                            _ => None,
                        })
                        .collect();
                    let raw_modules = self.load_cached_raw_modules(&hit_paths, &scanned)?;
                    let ws = resolve_workspace(&raw_modules);
                    if !self.is_in_memory() {
                        let ws_blobs = encode_workspace_blobs(&ws)?;
                        self.conn.execute(
                            "INSERT OR REPLACE INTO workspace_cache(\
                                id, workspace_fp, core_blob, refs_blob, parameters_blob, call_sites_blob\
                             ) VALUES (1, ?1, ?2, ?3, ?4, ?5);",
                            params![
                                workspace_fp,
                                ws_blobs.core,
                                ws_blobs.refs,
                                ws_blobs.parameters,
                                ws_blobs.call_sites,
                            ],
                        )?;
                    }
                    self.workspace = Some(ws);
                    self.loaded_slices = WorkspaceSlices::ALL;
                    self.workspace_fp = Some(workspace_fp.clone());
                    self.entrypoints.clear();
                }
            } else {
                self.load_missing_slices(effective_slices)?;
            }

            let sqlite_fp: Option<String> = self
                .conn
                .query_row(
                    "SELECT value FROM meta WHERE key = 'sqlite_workspace_fp';",
                    [],
                    |row| row.get(0),
                )
                .ok();
            if sqlite_fp.as_deref() == Some(workspace_fp.as_str()) {
                self.sqlite_facts_stale = false;
                self.sqlite_entrypoints_stale = false;
                if loaded_from_disk {
                    self.entrypoints = self.load_entrypoints_from_sqlite()?;
                }
            } else {
                self.sqlite_facts_stale = true;
                self.sqlite_entrypoints_stale = !self.entrypoints.is_empty();
            }
        } else {
            let extracted_misses: Vec<ExtractedMiss> = scanned
                .par_iter()
                .map(|item| match item {
                    ScannedFile::CacheMiss {
                        module,
                        content_hash,
                        source,
                    } => {
                        let facts = extract_file_facts(
                            &module.file_path,
                            source,
                            &module.module_id,
                            module.is_package,
                            content_hash,
                        )
                        .map_err(|err| {
                            (
                                module.file_path.clone(),
                                content_hash.clone(),
                                module.module_id.clone(),
                                module.is_package,
                                format!("{}: {err}", module.file_path),
                            )
                        })?;
                        let blob = encode_raw_module(&facts).map_err(|err| {
                            (
                                module.file_path.clone(),
                                content_hash.clone(),
                                module.module_id.clone(),
                                module.is_package,
                                format!("{}: {err}", module.file_path),
                            )
                        })?;
                        Ok(Some((facts, blob)))
                    }
                    ScannedFile::CacheHit { .. }
                    | ScannedFile::CachedParseError { .. }
                    | ScannedFile::Error { .. } => Ok(None),
                })
                .collect();

            let hit_blobs: HashMap<String, Vec<u8>> = if cache_hits > 0 {
                let hit_paths: BTreeSet<&str> = scanned
                    .iter()
                    .filter_map(|s| match s {
                        ScannedFile::CacheHit { module, .. } => Some(module.file_path.as_str()),
                        _ => None,
                    })
                    .collect();
                self.load_cached_blobs(&hit_paths)?
            } else {
                HashMap::new()
            };

            let deserialized_hits: Vec<Result<Option<RawModuleFacts>, PywardError>> = scanned
                .par_iter()
                .map(|item| match item {
                    ScannedFile::CacheHit { module, .. } => {
                        let bytes = hit_blobs.get(&module.file_path).ok_or_else(|| {
                            PywardError::SqlQuery(format!(
                                "Missing file_cache blob for '{}'",
                                module.file_path
                            ))
                        })?;
                        let facts = decode_raw_module(bytes)?;
                        Ok(Some(facts))
                    }
                    _ => Ok(None),
                })
                .collect();

            let mut raw_modules = Vec::with_capacity(discovered.len());
            let mut updated_cache: Vec<CacheWriteRow> = Vec::new();

            for ((item, miss_res), hit_res) in scanned
                .into_iter()
                .zip(extracted_misses)
                .zip(deserialized_hits)
            {
                match item {
                    ScannedFile::CacheHit { .. } => {
                        if let Some(facts) = hit_res? {
                            raw_modules.push(facts);
                        }
                    }
                    ScannedFile::CacheMiss {
                        module,
                        content_hash,
                        ..
                    } => match miss_res {
                        Ok(Some((facts, blob))) => {
                            if cached_error_meta.contains_key(&module.file_path) {
                                deleted_error_paths.push(module.file_path.clone());
                            }
                            updated_cache.push((
                                module.file_path,
                                content_hash,
                                module.module_id,
                                i64::from(module.is_package),
                                blob,
                            ));
                            raw_modules.push(facts);
                        }
                        Ok(None) => {}
                        Err((err_path, err_hash, err_mod, err_is_pkg, msg)) => {
                            parse_errors.push(msg.clone());
                            if cached_meta.contains_key(&err_path) {
                                deleted_paths.push(err_path.clone());
                            }
                            updated_parse_errors.push((
                                err_path,
                                err_hash,
                                err_mod,
                                i64::from(err_is_pkg),
                                msg,
                            ));
                        }
                    },
                    ScannedFile::CachedParseError { .. } | ScannedFile::Error { .. } => {}
                }
            }

            let actual_entries: Vec<(&str, &str, &str, bool)> = raw_modules
                .iter()
                .map(|m| {
                    (
                        m.file_path.as_str(),
                        m.content_hash.as_str(),
                        m.module_id.as_str(),
                        m.is_package,
                    )
                })
                .collect();
            let actual_workspace_fp = compute_workspace_fingerprint(&actual_entries);
            let existing_ws_fp: Option<String> = self
                .conn
                .query_row(
                    "SELECT workspace_fp FROM workspace_cache WHERE id = 1;",
                    [],
                    |row| row.get(0),
                )
                .ok();
            let existing_sqlite_fp: Option<String> = self
                .conn
                .query_row(
                    "SELECT value FROM meta WHERE key = 'sqlite_workspace_fp';",
                    [],
                    |row| row.get(0),
                )
                .ok();
            let ws_fp_unchanged =
                !opts.force && existing_ws_fp.as_deref() == Some(actual_workspace_fp.as_str());
            let sqlite_already_synced =
                !opts.force && existing_sqlite_fp.as_deref() == Some(actual_workspace_fp.as_str());

            let workspace = resolve_workspace(&raw_modules);
            let ws_blobs = if self.is_in_memory() || ws_fp_unchanged {
                None
            } else {
                Some(encode_workspace_blobs(&workspace)?)
            };

            {
                let tx = self.conn.transaction()?;
                write_cache_updates(
                    &tx,
                    &updated_cache,
                    &deleted_paths,
                    &updated_parse_errors,
                    &deleted_error_paths,
                    ws_blobs.as_ref().map(|b| (actual_workspace_fp.as_str(), b)),
                    !sqlite_already_synced,
                )?;
                tx.commit()?;
            }

            self.workspace = Some(workspace);
            self.loaded_slices = WorkspaceSlices::ALL;
            self.workspace_fp = Some(actual_workspace_fp);
            if sqlite_already_synced {
                self.sqlite_facts_stale = false;
                self.sqlite_entrypoints_stale = false;
                self.entrypoints = self.load_entrypoints_from_sqlite()?;
            } else {
                self.entrypoints.clear();
                self.sqlite_facts_stale = true;
                self.sqlite_entrypoints_stale = false;
            }
        }

        if opts.materialize_sqlite {
            self.ensure_sqlite_materialized()?;
        }

        let (table_counts, ref_status_counts) = if opts.compute_stats {
            if let Some(ws) = self.workspace.as_ref() {
                (
                    compute_in_memory_table_counts(ws, &self.entrypoints),
                    compute_in_memory_ref_status_counts(ws),
                )
            } else {
                (BTreeMap::new(), BTreeMap::new())
            }
        } else {
            (BTreeMap::new(), BTreeMap::new())
        };

        let elapsed_ms = (started.elapsed().as_secs_f64() * 1000.0 * 100.0).round() / 100.0;
        Ok(IndexStats {
            total_files: discovered.len(),
            cache_hits,
            cache_misses,
            deleted_files: deleted_paths.len(),
            parse_errors,
            table_counts,
            ref_status_counts,
            elapsed_ms,
            db_path: self.db_path_str.clone(),
        })
    }

    fn load_cached_blobs(
        &self,
        hit_paths: &BTreeSet<&str>,
    ) -> Result<HashMap<String, Vec<u8>>, PywardError> {
        let mut blobs = HashMap::with_capacity(hit_paths.len());
        if hit_paths.is_empty() {
            return Ok(blobs);
        }
        let mut stmt = self
            .conn
            .prepare("SELECT file_path, raw_blob FROM file_cache;")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let file_path: String = row.get(0)?;
            if hit_paths.contains(file_path.as_str()) {
                let raw_blob: Vec<u8> = row.get(1)?;
                blobs.insert(file_path, raw_blob);
            }
        }
        Ok(blobs)
    }

    fn load_cached_raw_modules(
        &self,
        hit_paths: &BTreeSet<&str>,
        scanned: &[ScannedFile],
    ) -> Result<Vec<RawModuleFacts>, PywardError> {
        let blobs = self.load_cached_blobs(hit_paths)?;
        let decoded: Vec<Result<Option<RawModuleFacts>, PywardError>> = scanned
            .par_iter()
            .map(|item| match item {
                ScannedFile::CacheHit { module, .. } => {
                    let bytes = blobs.get(&module.file_path).ok_or_else(|| {
                        PywardError::SqlQuery(format!(
                            "Missing file_cache blob for '{}'",
                            module.file_path
                        ))
                    })?;
                    Ok(Some(decode_raw_module(bytes)?))
                }
                _ => Ok(None),
            })
            .collect();

        let mut out = Vec::with_capacity(hit_paths.len());
        for entry in decoded {
            if let Some(facts) = entry? {
                out.push(facts);
            }
        }
        Ok(out)
    }

    fn load_entrypoints_from_sqlite(&self) -> Result<EntrypointMap, PywardError> {
        let mut map = EntrypointMap::new();
        let mut stmt = self
            .conn
            .prepare("SELECT symbol_id, pack, reason FROM entrypoints;")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let sid: String = row.get(0)?;
            let pack: String = row.get(1)?;
            let reason: String = row.get(2)?;
            map.insert((sid, pack), reason);
        }
        Ok(map)
    }
}

fn write_cache_updates(
    tx: &Transaction<'_>,
    updated_cache: &[CacheWriteRow],
    deleted_paths: &[String],
    updated_parse_errors: &[ParseErrorWriteRow],
    deleted_error_paths: &[String],
    workspace_cache: Option<(&str, &WorkspaceCacheBlobs)>,
    invalidate_sqlite: bool,
) -> Result<(), PywardError> {
    if !deleted_paths.is_empty() {
        let mut del_stmt = tx.prepare("DELETE FROM file_cache WHERE file_path = ?1;")?;
        for path in deleted_paths {
            del_stmt.execute([path])?;
        }
    }

    if !deleted_error_paths.is_empty() {
        let mut del_err = tx.prepare("DELETE FROM parse_error_cache WHERE file_path = ?1;")?;
        for path in deleted_error_paths {
            del_err.execute([path])?;
        }
    }

    if !updated_cache.is_empty() {
        let mut cache_stmt = tx.prepare(
            "INSERT OR REPLACE INTO file_cache(file_path, content_hash, module_id, is_package, raw_blob) \
             VALUES (?1, ?2, ?3, ?4, ?5);",
        )?;
        for (file_path, content_hash, module_id, is_package, raw_blob) in updated_cache {
            cache_stmt.execute(params![
                file_path,
                content_hash,
                module_id,
                is_package,
                raw_blob
            ])?;
        }
    }

    if !updated_parse_errors.is_empty() {
        let mut err_stmt = tx.prepare(
            "INSERT OR REPLACE INTO parse_error_cache(file_path, content_hash, module_id, is_package, error_msg) \
             VALUES (?1, ?2, ?3, ?4, ?5);",
        )?;
        for (file_path, content_hash, module_id, is_package, error_msg) in updated_parse_errors {
            err_stmt.execute(params![
                file_path,
                content_hash,
                module_id,
                is_package,
                error_msg
            ])?;
        }
    }

    if let Some((workspace_fp, blobs)) = workspace_cache {
        tx.execute(
            "INSERT OR REPLACE INTO workspace_cache(\
                id, workspace_fp, core_blob, refs_blob, parameters_blob, call_sites_blob\
             ) VALUES (1, ?1, ?2, ?3, ?4, ?5);",
            params![
                workspace_fp,
                blobs.core,
                blobs.refs,
                blobs.parameters,
                blobs.call_sites,
            ],
        )?;
    }
    if invalidate_sqlite {
        tx.execute("DELETE FROM meta WHERE key = 'sqlite_workspace_fp';", [])?;
    }
    Ok(())
}

fn write_workspace_facts(
    tx: &Transaction<'_>,
    workspace: &ResolvedWorkspace,
) -> Result<(), PywardError> {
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

    use super::{FactStore, IndexOptions};
    use crate::schema::{CACHE_FORMAT_VERSION, SCHEMA_VERSION};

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

    #[test]
    fn migrates_legacy_raw_json_cache_preserving_schema_v2() {
        let dir = TempDir::new().unwrap();
        let root = dir.path();
        fs::write(root.join("mod_a.py"), "def f():\n    return 1\n").unwrap();
        let db_path = root.join(".pyward/cache.sqlite");
        fs::create_dir_all(db_path.parent().unwrap()).unwrap();
        {
            let conn = Connection::open(&db_path).unwrap();
            conn.execute_batch(
                "CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
                 INSERT INTO meta(key, value) VALUES ('schema_version', '2');
                 CREATE TABLE file_cache (
                     file_path TEXT PRIMARY KEY,
                     content_hash TEXT NOT NULL,
                     module_id TEXT NOT NULL,
                     is_package INTEGER NOT NULL,
                     raw_json TEXT NOT NULL
                 );",
            )
            .unwrap();
        }
        let mut store = FactStore::open(db_path.to_str().unwrap()).unwrap();
        let (_, ver_rows) = store
            .query("SELECT value FROM meta WHERE key = 'schema_version';")
            .unwrap();
        assert_eq!(
            ver_rows[0][0],
            serde_json::json!(SCHEMA_VERSION.to_string())
        );
        let (_, fmt_rows) = store
            .query("SELECT value FROM meta WHERE key = 'cache_format';")
            .unwrap();
        assert_eq!(fmt_rows[0][0], serde_json::json!(CACHE_FORMAT_VERSION));

        let stats = store.index(root, None, false).unwrap();
        assert_eq!(stats.total_files, 1);
        assert_eq!(stats.cache_misses, 1);
    }

    #[test]
    fn lazy_in_memory_mode_skips_sqlite_fact_writes_until_materialized() {
        let dir = TempDir::new().unwrap();
        let root = dir.path();
        fs::write(root.join("alpha.py"), "def hi():\n    return 42\n").unwrap();
        fs::write(root.join("beta.py"), "import alpha\n").unwrap();

        let db_path = root.join(".pyward/cache.sqlite");
        let mut store = FactStore::open(db_path.to_str().unwrap()).unwrap();
        let stats = store
            .index_with_options(root, None, IndexOptions::in_memory(false))
            .unwrap();
        assert_eq!(stats.total_files, 2);
        assert!(stats.table_counts.is_empty());
        assert_eq!(store.workspace().unwrap().modules.len(), 2);

        let (_, before) = store.query("SELECT COUNT(*) FROM modules;").unwrap();
        assert_eq!(before[0][0], serde_json::json!(0));

        store.ensure_sqlite_materialized().unwrap();
        let (_, after) = store.query("SELECT COUNT(*) FROM modules;").unwrap();
        assert_eq!(after[0][0], serde_json::json!(2));
        let (_, fp_rows) = store
            .query("SELECT value FROM meta WHERE key = 'sqlite_workspace_fp';")
            .unwrap();
        assert_eq!(fp_rows.len(), 1);
    }

    #[test]
    fn workspace_cache_warm_hit_across_store_reopen() {
        let dir = TempDir::new().unwrap();
        let root = dir.path();
        fs::write(root.join("a.py"), "def foo():\n    return 1\n").unwrap();
        fs::write(root.join("b.py"), "import a\nx = a.foo()\n").unwrap();

        let db_path = root.join(".pyward/cache.sqlite");
        let db_str = db_path.to_str().unwrap();

        let first_ws = {
            let mut store = FactStore::open(db_str).unwrap();
            let stats = store
                .index_with_options(root, None, IndexOptions::in_memory(false))
                .unwrap();
            assert_eq!(stats.cache_hits, 0);
            assert_eq!(stats.cache_misses, 2);
            store.workspace().unwrap().clone()
        };

        {
            let mut reopened = FactStore::open(db_str).unwrap();
            let stats = reopened
                .index_with_options(root, None, IndexOptions::in_memory(false))
                .unwrap();
            assert_eq!(stats.cache_hits, 2);
            assert_eq!(stats.cache_misses, 0);
            assert_eq!(reopened.workspace().unwrap(), &first_ws);
        }

        fs::write(root.join("b.py"), "import a\nx = a.foo() + 1\n").unwrap();
        let mut reopened2 = FactStore::open(db_str).unwrap();
        let inc = reopened2
            .index_with_options(root, None, IndexOptions::in_memory(false))
            .unwrap();
        assert_eq!(inc.cache_hits, 1);
        assert_eq!(inc.cache_misses, 1);
        assert_eq!(reopened2.workspace().unwrap().modules.len(), 2);
    }

    #[test]
    fn migrates_postcard_v1_cache_preserving_schema_v2() {
        let dir = TempDir::new().unwrap();
        let root = dir.path();
        fs::write(root.join("mod_a.py"), "def f():\n    return 1\n").unwrap();
        let db_path = root.join(".pyward/cache.sqlite");
        fs::create_dir_all(db_path.parent().unwrap()).unwrap();
        {
            let conn = Connection::open(&db_path).unwrap();
            conn.execute_batch(
                "CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
                 INSERT INTO meta(key, value) VALUES ('schema_version', '2');
                 INSERT INTO meta(key, value) VALUES ('cache_format', 'postcard_v1');
                 CREATE TABLE modules (
                     id TEXT PRIMARY KEY,
                     file_path TEXT NOT NULL UNIQUE,
                     is_package INTEGER NOT NULL,
                     content_hash TEXT NOT NULL,
                     has_explicit_all INTEGER NOT NULL DEFAULT 0,
                     has_dynamic_all INTEGER NOT NULL DEFAULT 0,
                     has_main_guard INTEGER NOT NULL DEFAULT 0
                 );
                 INSERT INTO modules(id, file_path, is_package, content_hash)
                 VALUES ('mod_a', 'mod_a.py', 0, 'legacy_hash');
                 CREATE TABLE file_cache (
                     file_path TEXT PRIMARY KEY,
                     content_hash TEXT NOT NULL,
                     module_id TEXT NOT NULL,
                     is_package INTEGER NOT NULL,
                     raw_blob BLOB NOT NULL
                 );
                 CREATE TABLE workspace_cache (
                     id INTEGER PRIMARY KEY CHECK (id = 1),
                     workspace_fp TEXT NOT NULL,
                     workspace_blob BLOB NOT NULL
                 );
                 INSERT INTO workspace_cache(id, workspace_fp, workspace_blob)
                 VALUES (1, 'old_fp', X'010203');",
            )
            .unwrap();
        }

        let mut store = FactStore::open(db_path.to_str().unwrap()).unwrap();
        let (_, ver_rows) = store
            .query("SELECT value FROM meta WHERE key = 'schema_version';")
            .unwrap();
        assert_eq!(
            ver_rows[0][0],
            serde_json::json!(SCHEMA_VERSION.to_string())
        );
        let (_, fmt_rows) = store
            .query("SELECT value FROM meta WHERE key = 'cache_format';")
            .unwrap();
        assert_eq!(fmt_rows[0][0], serde_json::json!(CACHE_FORMAT_VERSION));

        // Existing Schema v2 fact table row must survive the cache_format bump.
        let (_, mod_rows) = store
            .query("SELECT id, content_hash FROM modules;")
            .unwrap();
        assert_eq!(
            mod_rows,
            vec![vec![
                serde_json::json!("mod_a"),
                serde_json::json!("legacy_hash")
            ]]
        );

        let stats = store.index(root, None, false).unwrap();
        assert_eq!(stats.cache_misses, 1);
        let (_, ws_rows) = store
            .query("SELECT length(core_blob), length(refs_blob), length(parameters_blob), length(call_sites_blob) FROM workspace_cache WHERE id = 1;")
            .unwrap();
        assert_eq!(ws_rows.len(), 1);
        assert!(ws_rows[0].iter().all(|v| v.as_i64().unwrap_or(0) > 0));
    }

    #[test]
    fn zstd_blobs_round_trip_and_carry_zstd_magic() {
        const ZSTD_MAGIC: [u8; 4] = [0x28, 0xB5, 0x2F, 0xFD];

        let dir = TempDir::new().unwrap();
        let root = dir.path();
        fs::write(
            root.join("lib.py"),
            "def add(a: int, b: int = 1, label: str = 'λ') -> int:\n    return a + b\n",
        )
        .unwrap();
        fs::write(
            root.join("app.py"),
            "import lib\n\ndef run(x: int) -> int:\n    return lib.add(x, label='ok')\n",
        )
        .unwrap();
        let db_path = root.join(".pyward/cache.sqlite");
        let db_str = db_path.to_str().unwrap();

        let expected = {
            let mut store = FactStore::open(db_str).unwrap();
            store
                .index_with_options(root, None, IndexOptions::in_memory(false))
                .unwrap();
            store.workspace().unwrap().clone()
        };

        let conn = Connection::open(&db_path).unwrap();
        let mut fc_stmt = conn.prepare("SELECT raw_blob FROM file_cache;").unwrap();
        let mut fc_rows = fc_stmt.query([]).unwrap();
        let mut file_count = 0usize;
        while let Some(row) = fc_rows.next().unwrap() {
            let blob: Vec<u8> = row.get(0).unwrap();
            assert!(blob.starts_with(&ZSTD_MAGIC), "file_cache blob not zstd");
            file_count += 1;
        }
        assert_eq!(file_count, 2);

        let (core, refs, params, calls): (Vec<u8>, Vec<u8>, Vec<u8>, Vec<u8>) = conn
            .query_row(
                "SELECT core_blob, refs_blob, parameters_blob, call_sites_blob FROM workspace_cache WHERE id = 1;",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .unwrap();
        for (name, blob) in [
            ("core_blob", core),
            ("refs_blob", refs),
            ("parameters_blob", params),
            ("call_sites_blob", calls),
        ] {
            assert!(blob.starts_with(&ZSTD_MAGIC), "{name} not zstd");
        }

        let mut reopened = FactStore::open(db_str).unwrap();
        reopened
            .index_with_options(root, None, IndexOptions::in_memory(false))
            .unwrap();
        assert_eq!(reopened.workspace().unwrap(), &expected);
    }

    #[test]
    fn lazy_slice_loading_skips_unused_slices_and_materializes_all() {
        use crate::models::WorkspaceSlices;

        let dir = TempDir::new().unwrap();
        let root = dir.path();
        fs::write(
            root.join("svc.py"),
            "def greet(name: str, formal: bool = False) -> str:\n    return name\n",
        )
        .unwrap();
        fs::write(
            root.join("main.py"),
            "import svc\n\ndef entry(user: str) -> str:\n    return svc.greet(user, formal=True)\n",
        )
        .unwrap();
        let db_path = root.join(".pyward/cache.sqlite");
        let db_str = db_path.to_str().unwrap();

        let full_ws = {
            let mut store = FactStore::open(db_str).unwrap();
            store
                .index_with_options(root, None, IndexOptions::in_memory(false))
                .unwrap();
            store.workspace().unwrap().clone()
        };
        assert_ne!(full_ws.refs.as_slice(), &[]);
        assert_ne!(full_ws.parameters.as_slice(), &[]);
        assert_ne!(full_ws.call_sites.as_slice(), &[]);

        let mut lazy = FactStore::open(db_str).unwrap();
        lazy.index_with_options(
            root,
            None,
            IndexOptions::in_memory(false).with_slices(WorkspaceSlices::NONE),
        )
        .unwrap();
        assert_eq!(lazy.loaded_slices(), WorkspaceSlices::NONE);
        assert_eq!(lazy.workspace().unwrap().modules, full_ws.modules);
        assert_eq!(lazy.workspace().unwrap().refs.as_slice(), &[]);
        assert_eq!(lazy.workspace().unwrap().parameters.as_slice(), &[]);
        assert_eq!(lazy.workspace().unwrap().call_sites.as_slice(), &[]);

        // Demand only refs; parameters and call_sites must stay unloaded.
        let refs_only = WorkspaceSlices {
            refs: true,
            parameters: false,
            call_sites: false,
        };
        lazy.workspace_or_load_slices(refs_only).unwrap();
        assert_eq!(lazy.loaded_slices(), refs_only);
        assert_eq!(lazy.workspace().unwrap().refs, full_ws.refs);
        assert_eq!(lazy.workspace().unwrap().parameters.as_slice(), &[]);
        assert_eq!(lazy.workspace().unwrap().call_sites.as_slice(), &[]);

        // Materializing SQLite must load remaining slices before writing fact tables.
        lazy.ensure_sqlite_materialized().unwrap();
        assert_eq!(lazy.loaded_slices(), WorkspaceSlices::ALL);
        let counts = lazy.get_table_counts().unwrap();
        assert_eq!(counts.get("refs").copied(), Some(full_ws.refs.len()));
        assert_eq!(
            counts.get("parameters").copied(),
            Some(full_ws.parameters.len())
        );
        assert_eq!(
            counts.get("call_sites").copied(),
            Some(full_ws.call_sites.len())
        );
    }

    #[test]
    fn corrupt_workspace_slice_rebuilds_cleanly_from_file_cache() {
        let dir = TempDir::new().unwrap();
        let root = dir.path();
        fs::write(root.join("a.py"), "def fn(x: int) -> int:\n    return x\n").unwrap();
        fs::write(root.join("b.py"), "import a\ny = a.fn(42)\n").unwrap();
        let db_path = root.join(".pyward/cache.sqlite");
        let db_str = db_path.to_str().unwrap();

        let expected = {
            let mut store = FactStore::open(db_str).unwrap();
            store
                .index_with_options(root, None, IndexOptions::in_memory(false))
                .unwrap();
            store.workspace().unwrap().clone()
        };

        {
            let conn = Connection::open(&db_path).unwrap();
            conn.execute(
                "UPDATE workspace_cache SET call_sites_blob = X'DEADBEEF' WHERE id = 1;",
                [],
            )
            .unwrap();
        }

        let mut recovered = FactStore::open(db_str).unwrap();
        let stats = recovered
            .index_with_options(root, None, IndexOptions::in_memory(false))
            .unwrap();
        assert_eq!(stats.cache_hits, 2);
        assert_eq!(stats.cache_misses, 0);
        assert_eq!(recovered.workspace().unwrap(), &expected);
    }
}
