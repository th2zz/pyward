use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Pass 1 extracted symbol definition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RawSymbol {
    pub id: String,
    pub module_id: String,
    pub parent_symbol_id: Option<String>,
    pub name: String,
    pub kind: String,
    pub visibility: String,
    pub is_exported: bool,
    pub line: usize,
    pub col: usize,
    pub end_line: usize,
    pub end_col: usize,
    #[serde(default)]
    pub is_top_level: bool,
    #[serde(default)]
    pub is_async: bool,
    #[serde(default)]
    pub return_annotation_expr: Option<String>,
}

/// Pass 1 extracted import edge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RawImport {
    pub from_module_id: String,
    pub to_module_id: String,
    pub imported_name: Option<String>,
    pub alias: String,
    pub is_type_checking: bool,
    pub is_lazy: bool,
    pub in_symbol_id: Option<String>,
    pub line: usize,
    pub col: usize,
    #[serde(default)]
    pub is_redundant_alias: bool,
}

/// Pass 1 extracted class inheritance edge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RawInherit {
    pub class_symbol_id: String,
    pub base_expr: String,
    pub position: usize,
    pub line: usize,
    pub col: usize,
}

/// Pass 1 extracted decorator applied to a class, function, or method.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RawDecorator {
    pub target_symbol_id: String,
    pub decorator_expr: String,
    pub root_name: String,
    pub attr_name: Option<String>,
    pub is_call: bool,
    pub arg_summary_json: String,
    pub line: usize,
    pub col: usize,
    #[serde(default)]
    pub target_expr: Option<String>,
    #[serde(default)]
    pub receiver_expr: Option<String>,
    #[serde(default)]
    pub receiver_is_local: bool,
    #[serde(default)]
    pub has_dependencies: bool,
    #[serde(default)]
    pub dependency_exprs: Vec<String>,
}

/// Pass 1 extracted callable parameter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RawParameter {
    pub symbol_id: String,
    pub name: String,
    pub position: usize,
    pub kind: String,
    pub annotation_expr: Option<String>,
    pub primary_annotation_expr: Option<String>,
    pub default_expr: Option<String>,
    pub default_call_expr: Option<String>,
    pub line: usize,
    pub col: usize,
}

/// Pass 1 extracted symbol/attribute/annotation reference.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RawRef {
    pub from_module_id: String,
    pub from_symbol_id: String,
    pub raw_expr: String,
    pub ref_kind: String,
    pub line: usize,
    pub col: usize,
    #[serde(default)]
    pub target_expr: Option<String>,
    #[serde(default)]
    pub is_local_root: bool,
}

/// Pass 1 extracted call-site argument and context metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RawCallSite {
    pub from_module_id: String,
    pub from_symbol_id: String,
    pub raw_expr: String,
    pub arg_count: usize,
    pub pos_args_json: String,
    pub kwargs_json: String,
    pub in_loop: bool,
    pub in_async: bool,
    pub line: usize,
    pub col: usize,
    #[serde(default)]
    pub target_expr: Option<String>,
    #[serde(default)]
    pub is_local_root: bool,
}

/// Pass 1 extracted dynamic language escape hatch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RawDynamicEscape {
    pub module_id: String,
    pub symbol_id: Option<String>,
    pub kind: String,
    pub target_hint: Option<String>,
    pub line: usize,
    pub col: usize,
}

/// Pass 1 extracted FastAPI/APIRouter constructor assignment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RawRouterConstructor {
    pub module_id: String,
    pub scope_symbol_id: String,
    pub target_expr: String,
    pub target_is_local: bool,
    pub constructor_expr: String,
    pub constructor_is_local: bool,
    pub has_dependencies: bool,
    pub dependency_exprs: Vec<String>,
    pub line: usize,
    pub col: usize,
}

/// Pass 1 extracted simple name/attribute assignment that may alias a router.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RawRouterAlias {
    pub module_id: String,
    pub scope_symbol_id: String,
    pub target_expr: String,
    pub target_is_local: bool,
    pub source_expr: String,
    pub source_is_local: bool,
}

/// Pass 1 extracted `FastAPI` `include_router(...)` mount call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RawRouterMount {
    pub module_id: String,
    pub scope_symbol_id: String,
    pub parent_expr: String,
    pub parent_is_local: bool,
    pub child_expr: String,
    pub child_is_local: bool,
    pub has_dependencies: bool,
    pub dependency_exprs: Vec<String>,
    pub line: usize,
    pub col: usize,
}

/// Complete Pass 1 extracted facts for a single Python module.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RawModuleFacts {
    pub module_id: String,
    pub file_path: String,
    pub is_package: bool,
    pub content_hash: String,
    pub has_explicit_all: bool,
    pub has_dynamic_all: bool,
    #[serde(default)]
    pub has_main_guard: bool,
    #[serde(default)]
    pub explicit_all_names: Vec<String>,
    #[serde(default)]
    pub symbols: Vec<RawSymbol>,
    #[serde(default)]
    pub imports: Vec<RawImport>,
    #[serde(default)]
    pub inherits: Vec<RawInherit>,
    #[serde(default)]
    pub decorators: Vec<RawDecorator>,
    #[serde(default)]
    pub parameters: Vec<RawParameter>,
    #[serde(default)]
    pub refs: Vec<RawRef>,
    #[serde(default)]
    pub call_sites: Vec<RawCallSite>,
    #[serde(default)]
    pub dynamic_escapes: Vec<RawDynamicEscape>,
    #[serde(default)]
    pub router_constructors: Vec<RawRouterConstructor>,
    #[serde(default)]
    pub router_aliases: Vec<RawRouterAlias>,
    #[serde(default)]
    pub router_mounts: Vec<RawRouterMount>,
}

/// Pass 2 resolved import edge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedImport {
    pub from_module_id: String,
    pub to_module_id: String,
    pub imported_name: Option<String>,
    pub alias: String,
    pub target_symbol_id: Option<String>,
    pub is_internal: bool,
    pub is_type_checking: bool,
    pub is_lazy: bool,
    pub in_symbol_id: Option<String>,
    pub line: usize,
    pub col: usize,
}

/// Pass 2 resolved package/module re-export.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedReexport {
    pub exporting_module_id: String,
    pub exported_name: String,
    pub target_symbol_id: String,
    pub is_in_all: bool,
    pub line: usize,
    pub col: usize,
}

/// Pass 2 resolved class inheritance edge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedInherit {
    pub class_symbol_id: String,
    pub base_expr: String,
    pub base_symbol_id: Option<String>,
    pub position: usize,
    pub line: usize,
    pub col: usize,
}

/// Pass 2 resolved decorator record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedDecorator {
    pub target_symbol_id: String,
    pub decorator_expr: String,
    pub resolved_symbol_id: Option<String>,
    pub root_name: String,
    pub attr_name: Option<String>,
    pub is_call: bool,
    pub arg_summary_json: String,
    pub line: usize,
    pub col: usize,
    #[serde(default)]
    pub receiver_router_id: Option<String>,
    #[serde(default)]
    pub has_dependencies: bool,
    #[serde(default)]
    pub dependency_symbol_ids: Vec<String>,
}

/// Pass 2 resolved callable parameter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedParameter {
    pub symbol_id: String,
    pub name: String,
    pub position: usize,
    pub kind: String,
    pub annotation_expr: Option<String>,
    pub annotation_symbol_id: Option<String>,
    pub default_expr: Option<String>,
    pub default_call_symbol_id: Option<String>,
    pub line: usize,
    pub col: usize,
}

/// Pass 2 resolved cross-file or intra-module reference.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedRef {
    pub from_module_id: String,
    pub from_symbol_id: String,
    pub to_symbol_id: Option<String>,
    pub raw_expr: String,
    pub ref_kind: String,
    pub resolution_status: String,
    pub line: usize,
    pub col: usize,
}

/// Pass 2 resolved call site.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedCallSite {
    pub from_module_id: String,
    pub from_symbol_id: String,
    pub to_symbol_id: Option<String>,
    pub raw_expr: String,
    pub arg_count: usize,
    pub pos_args_json: String,
    pub kwargs_json: String,
    pub in_loop: bool,
    pub in_async: bool,
    pub line: usize,
    pub col: usize,
}

/// Pass 2 resolved module metadata mirroring the `modules` fact table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedModule {
    pub module_id: String,
    pub file_path: String,
    pub is_package: bool,
    pub content_hash: String,
    pub has_explicit_all: bool,
    pub has_dynamic_all: bool,
    pub has_main_guard: bool,
}

/// Pass 2 resolved `FastAPI` router/app node with inherited mount dependencies.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedRouter {
    pub router_id: String,
    pub has_dependencies: bool,
    pub dependency_symbol_ids: Vec<String>,
    pub dependency_exprs: Vec<String>,
}

/// Derived entry-point map keyed by `(symbol_id, pack)` -> `reason`.
pub type EntrypointMap = BTreeMap<(String, String), String>;

/// Whole-workspace Pass 2 resolved facts ready for in-memory evaluation or SQLite insertion.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedWorkspace {
    pub modules: Vec<ResolvedModule>,
    pub symbols: Vec<RawSymbol>,
    pub imports: Vec<ResolvedImport>,
    pub reexports: Vec<ResolvedReexport>,
    pub inherits: Vec<ResolvedInherit>,
    pub decorators: Vec<ResolvedDecorator>,
    pub parameters: Vec<ResolvedParameter>,
    pub refs: Vec<ResolvedRef>,
    pub call_sites: Vec<ResolvedCallSite>,
    pub dynamic_escapes: Vec<RawDynamicEscape>,
    #[serde(default)]
    pub routers: Vec<ResolvedRouter>,
}

/// Summary statistics returned by workspace indexing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IndexStats {
    pub total_files: usize,
    pub cache_hits: usize,
    pub cache_misses: usize,
    pub deleted_files: usize,
    pub parse_errors: Vec<String>,
    pub table_counts: BTreeMap<String, usize>,
    pub ref_status_counts: BTreeMap<String, usize>,
    pub elapsed_ms: f64,
    pub db_path: String,
}
