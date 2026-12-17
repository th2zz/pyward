#![allow(
    clippy::unwrap_used,
    reason = "integration tests unwrap fixture setup and assertions"
)]

use std::fs;
use std::path::{Path, PathBuf};

use pyward_core::diagnostics::{format_json, format_sarif, format_text};
use pyward_core::engine::evaluate_rules;
use pyward_core::entrypoints::populate_entrypoints;
use pyward_core::extractor::extract_file_facts;
use pyward_core::rule_tester::run_rule_tests;
use pyward_core::rules::load_rules;
use pyward_core::store::{FactStore, IndexOptions};
use serde_json::Value;
use tempfile::TempDir;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

fn write_files(root: &Path, files: &[(&str, &str)]) {
    for (rel, content) in files {
        let target = root.join(rel);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(target, content).unwrap();
    }
}

#[test]
fn examples_rules_suite_passes_all_40_fixtures() {
    let examples_dir = repo_root().join("examples/rules");
    let rules = load_rules(&examples_dir, true).unwrap();
    let report = run_rule_tests(&rules).unwrap();
    assert_eq!(report.failed, 0, "failed fixtures: {:?}", report.results);
    assert_eq!(report.total, 40);
    assert_eq!(report.passed, 40);
}

#[test]
fn submodule_import_edge_and_init_precedence_match_python_semantics() {
    let dir = TempDir::new().unwrap();
    write_files(
        dir.path(),
        &[
            ("example/__init__.py", ""),
            ("example/core/__init__.py", ""),
            ("example/shared/__init__.py", ""),
            ("example/web/__init__.py", ""),
            (
                "example/web/endpoint.py",
                "def handle():\n    return 'ok'\n",
            ),
            ("example/core/job.py", "from example.shared import helper\n"),
            ("example/shared/helper.py", "import example.web.endpoint\n"),
            (
                "example/direct/__init__.py",
                "def thing():\n    return 'direct'\n",
            ),
            ("example/direct/thing.py", "import example.web.endpoint\n"),
            ("example/caller.py", "from example.direct import thing\n"),
            (
                "rules.yaml",
                r"
rules:
  - id: core-web-boundary
    kind: forbid_import_path
    from: [example.core.**]
    to: [example.web.**]
    message: Keep web dependencies out of core.
  - id: caller-web-boundary
    kind: forbid_import_path
    from: [example.caller]
    to: [example.web.**]
    message: Keep web dependencies out of caller.
",
            ),
        ],
    );

    let rules = load_rules(&dir.path().join("rules.yaml"), false).unwrap();
    let mut store = FactStore::open(":memory:").unwrap();
    store.index(dir.path(), None, false).unwrap();

    let diags = evaluate_rules(&mut store, dir.path(), &rules).unwrap();
    assert_eq!(
        diags.len(),
        1,
        "expected only core->shared->web violation: {diags:?}"
    );
    assert_eq!(diags[0].rule_id, "core-web-boundary");
    let hops: Vec<&str> = diags[0]
        .witness_path
        .iter()
        .map(|h| h.to_module.as_str())
        .collect();
    assert_eq!(hops, vec!["example.shared.helper", "example.web.endpoint"]);

    // Verify `from example.direct import thing` resolved to `example.direct:thing`, not submodule.
    let (_, rows) = store
        .query("SELECT to_module_id, target_symbol_id FROM imports WHERE from_module_id = 'example.caller';")
        .unwrap();
    assert_eq!(rows[0][0], Value::String("example.direct".to_owned()));
    assert_eq!(rows[0][1], Value::String("example.direct:thing".to_owned()));
}

#[test]
fn cyclic_reexports_and_aliased_forbid_usage_across_kinds() {
    let dir = TempDir::new().unwrap();
    write_files(
        dir.path(),
        &[
            (
                "pkg/__init__.py",
                "from pkg.api import Banned as ExportedBanned, helper as h\n",
            ),
            (
                "pkg/api.py",
                "from pkg.a import x\nclass Banned:\n    pass\ndef helper():\n    return 1\n",
            ),
            ("pkg/a.py", "from pkg.b import y\nx = 1\n"),
            ("pkg/b.py", "from pkg.a import x\ny = 2\n"),
            (
                "pkg/use.py",
                r"
import pkg
from pkg import ExportedBanned as AliasCls

class Child(AliasCls):
    pass

items: list[AliasCls] = []
val = AliasCls()
attr = pkg.ExportedBanned
",
            ),
            (
                "rules.yaml",
                r#"
rules:
  - id: no-banned-usage
    kind: forbid_usage
    targets: ["pkg.api:Banned"]
    kinds: [call, inherits, attribute]
    message: Do not use Banned.
"#,
            ),
        ],
    );

    let rules = load_rules(&dir.path().join("rules.yaml"), false).unwrap();
    let mut store = FactStore::open(":memory:").unwrap();
    store.index(dir.path(), None, false).unwrap();
    let diags = evaluate_rules(&mut store, dir.path(), &rules).unwrap();
    assert_eq!(diags.len(), 3, "diags: {diags:?}");
    let kinds: Vec<&str> = diags
        .iter()
        .map(|d| d.witness_path[0].kind.as_str())
        .collect();
    assert!(kinds.contains(&"inherits"));
    assert!(kinds.contains(&"call"));
    assert!(kinds.contains(&"attribute"));
}

#[test]
fn dead_symbols_packs_and_dynamic_escape_confidence_downgrade() {
    let dir = TempDir::new().unwrap();
    write_files(
        dir.path(),
        &[
            (
                "pyproject.toml",
                "[project]\nname = \"demo\"\n[project.scripts]\nrun-cli = \"app.cli:entrypoint\"\n",
            ),
            ("app/__init__.py", ""),
            (
                "app/cli.py",
                r"
from app.models import UserModel

def entrypoint():
    return UserModel.validate_age(10)

def orphaned_static():
    return 42
",
            ),
            (
                "app/models.py",
                r#"
class BaseModel:
    pass

class UserModel(BaseModel):
    @classmethod
    def validate_age(cls, v):
        return v

    @field_validator("name")
    def check_name(cls, v):
        return v
"#,
            ),
            (
                "app/dyn_mod.py",
                r#"
import importlib

def orphaned_with_escape():
    return importlib.import_module("app.cli")
"#,
            ),
            (
                "tests/test_sample.py",
                r"
class TestSuite:
    def test_case(self):
        pass
",
            ),
            (
                "rules.yaml",
                r"
rules:
  - id: dead-code
    kind: dead_symbols
    entrypoint_packs: [fastapi, pytest, pydantic, cli-main, pyproject-scripts]
    min_confidence: medium
    message: Unused symbol
",
            ),
        ],
    );

    let rules = load_rules(&dir.path().join("rules.yaml"), false).unwrap();
    let mut store = FactStore::open(":memory:").unwrap();
    store.index(dir.path(), None, false).unwrap();
    let ep_count = populate_entrypoints(&mut store, dir.path(), None).unwrap();
    assert!(ep_count >= 4);

    let diags = evaluate_rules(&mut store, dir.path(), &rules).unwrap();
    let sym_confs: Vec<(&str, &str)> = diags
        .iter()
        .map(|d| {
            (
                d.primary_location.symbol.as_deref().unwrap_or(""),
                d.confidence.as_str(),
            )
        })
        .collect();

    assert!(sym_confs.contains(&("app.cli:orphaned_static", "high")));
    assert!(sym_confs.contains(&("app.dyn_mod:orphaned_with_escape", "medium")));
    assert!(!sym_confs.iter().any(|(s, _)| s.contains("check_name")));
    assert!(!sym_confs.iter().any(|(s, _)| s.contains("entrypoint")));
    assert!(!sym_confs.iter().any(|(s, _)| s.contains("test_case")));

    let json_text = format_json(&diags, None);
    let sarif_text = format_sarif(&diags);
    let text_out = format_text(&diags);
    assert!(json_text.contains("\"schema_version\": \"1.0\""));
    assert!(sarif_text.contains("\"version\": \"2.1.0\""));
    assert!(text_out.contains("Found 2 violation(s)."));
}

#[test]
fn inline_suppression_anti_cheating_and_diagnostic_formats() {
    let dir = TempDir::new().unwrap();
    write_files(
        dir.path(),
        &[
            (
                "app.py",
                r"
import banned_pkg  # pyward: ignore[no-banned] -- legacy
import other_mod  # pyward: ignore[allow-with-reason]
import ok_mod  # pyward: ignore[allow-with-reason] -- approved legacy exception
",
            ),
            (
                "rules_strict.yaml",
                r"
rules:
  - id: no-banned
    kind: restrict_import
    targets: [banned_pkg]
    allow_in: [compat.**]
    message: Banned import.
  - id: allow-with-reason
    kind: restrict_import
    targets: [other_mod, ok_mod]
    allow_in: [compat.**]
    allow_inline_ignore: true
    require_ignore_reason: true
    message: Other banned import.
",
            ),
        ],
    );

    let rules = load_rules(&dir.path().join("rules_strict.yaml"), false).unwrap();
    let mut store = FactStore::open(":memory:").unwrap();
    store.index(dir.path(), None, false).unwrap();
    let diags = evaluate_rules(&mut store, dir.path(), &rules).unwrap();

    // `banned_pkg` (inline ignore disabled) and `other_mod` (missing reason) fail;
    // `ok_mod` (reason provided when enabled) is suppressed.
    assert_eq!(diags.len(), 2, "diags: {diags:?}");
    let banned_diag = diags.iter().find(|d| d.rule_id == "no-banned").unwrap();
    assert!(
        banned_diag
            .suggested_fix
            .as_deref()
            .unwrap()
            .contains("Inline suppression is disabled")
    );
    let reason_diag = diags
        .iter()
        .find(|d| d.rule_id == "allow-with-reason")
        .unwrap();
    assert_eq!(reason_diag.primary_location.line, 3);
    assert!(
        reason_diag
            .suggested_fix
            .as_deref()
            .unwrap_or_default()
            .contains("reason"),
        "expected missing-reason guidance: {reason_diag:?}"
    );

    let text = format_text(&diags);
    assert!(text.contains("no-banned"));
    assert!(text.contains("allow-with-reason"));
    assert!(text.contains("app.py:2:"));

    let json_val: Value = serde_json::from_str(&format_json(&diags, Some("main"))).unwrap();
    assert_eq!(json_val["schema_version"], "1.0");
    assert_eq!(json_val["tool"], "pyward");
    assert_eq!(json_val["tool_version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(json_val["diff_base"], "main");
    let first_hop = &json_val["diagnostics"][0]["witness_path"][0];
    assert_eq!(first_hop["hop"], 1);
    assert!(first_hop["kind"].is_string());
    assert!(first_hop["file"].is_string());

    let sarif_val: Value = serde_json::from_str(&format_sarif(&diags)).unwrap();
    assert!(
        sarif_val["$schema"]
            .as_str()
            .unwrap_or_default()
            .contains("sarif")
    );
    assert_eq!(sarif_val["version"], "2.1.0");
    assert_eq!(
        sarif_val["runs"][0]["tool"]["driver"]["rules"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert!(sarif_val["runs"][0]["results"][0]["codeFlows"].is_array());
}

#[test]
fn rule_validation_rejects_malformed_configs() {
    let dir = TempDir::new().unwrap();

    write_files(
        dir.path(),
        &[
            ("bad_preset.yaml", "id: r1\nkind: nope\nmessage: m\n"),
            (
                "both_preset_query.yaml",
                "id: r1\nkind: forbid_usage\nquery: SELECT 1\nmessage: m\n",
            ),
            (
                "dup/a.yaml",
                "id: dup\nkind: forbid_usage\ntargets: [x]\nmessage: m\n",
            ),
            (
                "dup/b.yaml",
                "id: dup\nkind: forbid_usage\ntargets: [y]\nmessage: m\n",
            ),
            (
                "companion/rule.yaml",
                "id: known\nkind: forbid_usage\ntargets: [x]\nmessage: m\n",
            ),
            (
                "companion/rule_test.yaml",
                "rule_tests:\n  unknown_id:\n    pass: []\n",
            ),
        ],
    );

    assert!(load_rules(&dir.path().join("bad_preset.yaml"), false).is_err());
    assert!(load_rules(&dir.path().join("both_preset_query.yaml"), false).is_err());
    assert!(load_rules(&dir.path().join("dup"), false).is_err());
    assert!(load_rules(&dir.path().join("companion"), true).is_err());
}

#[test]
fn extractor_handles_lazy_imports_and_unicode_byte_cols() {
    let source = "x = 'héllo'\nlazy import pkg.mod\n";
    let facts = extract_file_facts("m.py", source, "m", false, "h").unwrap();
    assert_eq!(facts.imports.len(), 1);
    assert!(facts.imports[0].is_lazy);
    assert_eq!(facts.imports[0].line, 2);
}

#[test]
fn call_contract_and_require_contract_cover_all_clauses() {
    let dir = TempDir::new().unwrap();
    write_files(
        dir.path(),
        &[
            ("app/__init__.py", ""),
            ("app/base.py", "class BaseHandler:\n    pass\n"),
            (
                "app/service.py",
                r#"
from app.base import BaseHandler

def audit():
    pass

def route(auth: bool = False):
    def deco(fn):
        return fn
    return deco

class AuthDep:
    pass

class MidHandler(BaseHandler):
    pass

class LeafHandler(MidHandler):
    @route(auth=True)
    def handle(self, user: AuthDep) -> int:
        audit()
        return 1

    @route(auth=False)
    def bad_handle(self, raw):
        x = 1
        y = 2
        return x + y

async def runner(cmd: str):
    import httpx
    for _ in range(2):
        httpx.get(f"http://{cmd}")
"#,
            ),
            (
                "rules.yaml",
                r#"
rules:
  - id: handler-contract
    kind: require_contract
    where:
      in_modules: [app.service]
      symbol_kind: [method]
      decorated_with: ["route*"]
    require_all:
      decorator_kwarg_values:
        auth: true
      require_typed_params: true
      require_return_annotation: true
      calls: [audit]
      max_lines: 4
    message: Handler violates contract.
  - id: inherits-mid-contract
    kind: require_contract
    where:
      in_modules: [app.service]
      inherits_from: [BaseHandler]
    require_any:
      calls: [audit]
    message: Subclass must call audit.
  - id: http-contract
    kind: call_contract
    targets: [httpx.get]
    require_kwargs: [timeout]
    forbid_in_async: true
    forbid_in_loop: true
    forbid_arg_kinds: [fstring]
    message: Unsafe httpx.get call.
"#,
            ),
        ],
    );

    let rules = load_rules(&dir.path().join("rules.yaml"), false).unwrap();
    let mut store = FactStore::open(":memory:").unwrap();
    store.index(dir.path(), None, false).unwrap();
    let diags = evaluate_rules(&mut store, dir.path(), &rules).unwrap();

    // bad_handle violates handler-contract; MidHandler violates inherits-mid-contract; runner's httpx.get violates http-contract.
    let ids: Vec<&str> = diags.iter().map(|d| d.rule_id.as_str()).collect();
    assert!(ids.contains(&"handler-contract"), "diags: {diags:?}");
    assert!(ids.contains(&"inherits-mid-contract"), "diags: {diags:?}");
    assert!(ids.contains(&"http-contract"), "diags: {diags:?}");
    assert!(!diags.iter().any(|d| d.primary_location.symbol.as_deref() == Some("app.service:LeafHandler.handle")));
}

#[test]
fn restrict_import_transitive_mode_and_symbol_exemptions() {
    let dir = TempDir::new().unwrap();
    write_files(
        dir.path(),
        &[
            ("app/__init__.py", ""),
            ("app/adapters/__init__.py", ""),
            ("app/adapters/client.py", "import httpx\n"),
            ("app/models.py", "from httpx import HTTPError\n"),
            ("app/helper.py", "import httpx\n"),
            ("app/service.py", "import app.helper\n"),
            (
                "rules.yaml",
                r#"
rules:
  - id: restrict-httpx-transitive
    kind: restrict_import
    targets: [httpx]
    allow_in: [app.adapters.**]
    allow_symbols: ["httpx:*Error"]
    mode: transitive
    message: Route httpx calls through adapters.
"#,
            ),
        ],
    );

    let rules = load_rules(&dir.path().join("rules.yaml"), false).unwrap();
    let mut store = FactStore::open(":memory:").unwrap();
    store.index(dir.path(), None, false).unwrap();
    let diags = evaluate_rules(&mut store, dir.path(), &rules).unwrap();

    // app.adapters.client (allowed) and app.models (only HTTPError) pass; app.helper and
    // app.service (transitively reaching httpx via app.helper) fail.
    let files: Vec<&str> = diags
        .iter()
        .map(|d| d.primary_location.file.as_str())
        .collect();
    assert!(files.contains(&"app/helper.py"), "diags: {diags:?}");
    assert!(files.contains(&"app/service.py"), "diags: {diags:?}");
    assert!(!files.contains(&"app/adapters/client.py"));
    assert!(!files.contains(&"app/models.py"));
}

#[test]
fn tier2_sql_rule_evaluation_and_readonly_guard() {
    let dir = TempDir::new().unwrap();
    write_files(
        dir.path(),
        &[
            ("pkg/__init__.py", ""),
            ("pkg/mod.py", "import boto3\n"),
            (
                "read_rule.yaml",
                r"
id: sql-no-boto3
message: Found banned import via SQL.
query: |
  SELECT m.file_path, i.line, i.col, 'Avoid boto3 in ' || m.id AS message
  FROM imports i
  JOIN modules m ON m.id = i.from_module_id
  WHERE i.to_module_id = 'boto3'
",
            ),
            (
                "write_rule.yaml",
                r"
id: sql-mutation-attempt
message: Attempt mutation.
query: DELETE FROM modules
",
            ),
        ],
    );

    let read_rules = load_rules(&dir.path().join("read_rule.yaml"), false).unwrap();
    let mut store = FactStore::open(":memory:").unwrap();
    store.index(dir.path(), None, false).unwrap();
    let diags = evaluate_rules(&mut store, dir.path(), &read_rules).unwrap();
    assert_eq!(diags.len(), 1);
    assert_eq!(diags[0].rule_id, "sql-no-boto3");
    assert_eq!(diags[0].message, "Avoid boto3 in pkg.mod");

    let write_rules = load_rules(&dir.path().join("write_rule.yaml"), false).unwrap();
    assert!(evaluate_rules(&mut store, dir.path(), &write_rules).is_err());
}

#[test]
fn call_and_require_contract_remaining_clauses_and_expect_validation() {
    let dir = TempDir::new().unwrap();
    write_files(
        dir.path(),
        &[
            ("svc/__init__.py", ""),
            (
                "svc/ops.py",
                r#"
import subprocess

def dep():
    return None

def dec(**kw):
    def wrap(fn):
        return fn
    return wrap

@dec(role="guest")
def endpoint(x=dep()):
    return x

def run_cmd():
    subprocess.run("echo hi", shell=True)
    subprocess.run(["echo", "ok"])
"#,
            ),
            (
                "rules.yaml",
                r#"
rules:
  - id: cmd-contract
    kind: call_contract
    targets: [subprocess.run]
    min_args: 2
    max_args: 1
    forbid_kwargs: [shell]
    require_kwarg_values:
      check: true
    forbid_arg_regex:
      "0": "echo hi"
    message: Invalid subprocess.run call.
  - id: endpoint-contract
    kind: require_contract
    where:
      in_modules: [svc.ops]
      symbol_kind: [function]
      decorated_with: [dec]
    forbid:
      has_parameter_default_call: [svc.ops:dep]
      has_decorator_kwarg: [role]
    message: Endpoint breaks forbidden clauses.
"#,
            ),
            (
                "bad_expect_line.yaml",
                r#"
id: r1
kind: forbid_usage
targets: [os.system]
message: m
tests:
  fail:
    - name: bad_line
      files:
        a.py: "x = 1\n"
      expect:
        - line: "3"
"#,
            ),
            (
                "bad_expect_file.yaml",
                r#"
id: r2
kind: forbid_usage
targets: [os.system]
message: m
tests:
  fail:
    - name: bad_file
      files:
        a.py: "x = 1\n"
      expect:
        - file: 123
"#,
            ),
        ],
    );

    let rules = load_rules(&dir.path().join("rules.yaml"), false).unwrap();
    let mut store = FactStore::open(":memory:").unwrap();
    store.index(dir.path(), None, false).unwrap();
    let diags = evaluate_rules(&mut store, dir.path(), &rules).unwrap();
    let cmd_hits = diags.iter().filter(|d| d.rule_id == "cmd-contract").count();
    let endpoint_hits = diags
        .iter()
        .filter(|d| d.rule_id == "endpoint-contract")
        .count();
    assert_eq!(cmd_hits, 2, "diags: {diags:?}");
    assert_eq!(endpoint_hits, 1, "diags: {diags:?}");

    assert!(load_rules(&dir.path().join("bad_expect_line.yaml"), true).is_err());
    assert!(load_rules(&dir.path().join("bad_expect_file.yaml"), true).is_err());
}

#[test]
fn lazy_tier1_and_auto_materialized_tier2_parity() {
    let dir = TempDir::new().unwrap();
    write_files(
        dir.path(),
        &[
            ("app/__init__.py", ""),
            ("app/db.py", "def query_db():\n    return []\n"),
            (
                "app/routes.py",
                "from app.db import query_db\n\nclass App:\n    def get(self, p):\n        return lambda fn: fn\n\napp = App()\n\n@app.get('/items')\ndef list_items():\n    return query_db()\n\ndef unused_fn():\n    return 1\n",
            ),
            (
                "tier1_rules.yaml",
                r"
rules:
  - id: no-routes-to-db
    kind: forbid_import_path
    from: [app.routes]
    to: [app.db]
    message: Keep db out of routes.
  - id: restrict-db
    kind: restrict_import
    targets: [app.db]
    allow_in: [app.repo.**]
    mode: direct
    message: Only repo can import db.
  - id: no-query-call
    kind: forbid_usage
    targets: [app.db:query_db]
    kinds: [call]
    message: Do not call query_db.
  - id: query-contract
    kind: call_contract
    targets: [app.db:query_db]
    min_args: 1
    message: query_db expects an arg.
  - id: require-ret
    kind: require_contract
    where:
      in_modules: [app.routes]
      symbol_kind: [function]
      name_matches: [list_items]
    require_all:
      require_return_annotation: true
    message: Route must declare return type.
  - id: dead-code
    kind: dead_symbols
    entrypoint_packs: [fastapi]
    include_kinds: [function]
    message: Unused symbol.
",
            ),
            (
                "tier2_rules.yaml",
                r"
rules:
  - id: sql-entrypoints
    message: Found fastapi entrypoint via SQL.
    query: |
      SELECT m.file_path AS file, s.line AS line, s.col AS col, e.symbol_id AS symbol
      FROM entrypoints e
      JOIN symbols s ON s.id = e.symbol_id
      JOIN modules m ON m.id = s.module_id
      WHERE e.pack = 'fastapi'
      ORDER BY s.line
",
            ),
            (
                "tier2_write.yaml",
                "id: write-attempt\nmessage: nope\nquery: DELETE FROM modules\n",
            ),
        ],
    );

    let tier1 = load_rules(&dir.path().join("tier1_rules.yaml"), false).unwrap();
    let tier2 = load_rules(&dir.path().join("tier2_rules.yaml"), false).unwrap();
    let tier2_write = load_rules(&dir.path().join("tier2_write.yaml"), false).unwrap();

    let mut store = FactStore::open(":memory:").unwrap();
    store
        .index_with_options(dir.path(), None, IndexOptions::in_memory(false))
        .unwrap();

    let t1_diags = evaluate_rules(&mut store, dir.path(), &tier1).unwrap();
    let t1_ids: Vec<&str> = t1_diags.iter().map(|d| d.rule_id.as_str()).collect();
    assert!(t1_ids.contains(&"no-routes-to-db"));
    assert!(t1_ids.contains(&"restrict-db"));
    assert!(t1_ids.contains(&"no-query-call"));
    assert!(t1_ids.contains(&"query-contract"));
    assert!(t1_ids.contains(&"require-ret"));
    assert!(t1_ids.contains(&"dead-code"));
    assert!(
        t1_diags
            .iter()
            .filter(|d| d.rule_id == "dead-code")
            .all(|d| d.primary_location.symbol.as_deref() == Some("app.routes:unused_fn")),
        "expected only unused_fn flagged by dead-code: {t1_diags:?}"
    );

    // SQLite fact tables should still be empty before any Tier 2 SQL runs.
    let (_, mod_count_before) = store.query("SELECT COUNT(*) FROM modules;").unwrap();
    assert_eq!(mod_count_before[0][0], Value::from(0));

    // Tier 2 evaluation should automatically materialize Schema v2 tables + entrypoints.
    let t2_diags = evaluate_rules(&mut store, dir.path(), &tier2).unwrap();
    assert_eq!(
        t2_diags.len(),
        1,
        "expected 1 fastapi entrypoint: {t2_diags:?}"
    );
    assert_eq!(
        t2_diags[0].primary_location.symbol.as_deref(),
        Some("app.routes:list_items")
    );

    let (_, mod_count_after) = store.query("SELECT COUNT(*) FROM modules;").unwrap();
    assert_eq!(mod_count_after[0][0], Value::from(3));

    assert!(evaluate_rules(&mut store, dir.path(), &tier2_write).is_err());
}

#[test]
fn parse_error_file_preserves_warm_cache_and_sqlite_materialization() {
    let dir = TempDir::new().unwrap();
    write_files(
        dir.path(),
        &[
            ("app/__init__.py", ""),
            ("app/core.py", "def ok() -> int:\n    return 1\n"),
            ("tests/syntax_error.py", "def broken(:\n"),
        ],
    );

    let db_path = dir.path().join(".pyward/cache.sqlite");
    let db_str = db_path.to_string_lossy().into_owned();

    // Run 1: cold full SQLite materialization with 1 parse-error fixture.
    {
        let mut store = FactStore::open(&db_str).unwrap();
        let stats = store.index(dir.path(), None, false).unwrap();
        assert_eq!(stats.total_files, 3);
        assert_eq!(stats.parse_errors.len(), 1);
        assert_eq!(stats.table_counts.get("modules").copied(), Some(2));
    }

    // Run 2: reopening the store with 0 edits must hit both file_cache and parse_error_cache
    // and preserve meta.sqlite_workspace_fp so SQLite is NOT re-materialized.
    {
        let mut store = FactStore::open(&db_str).unwrap();
        let stats = store
            .index_with_options(dir.path(), None, IndexOptions::in_memory(false))
            .unwrap();
        assert_eq!(stats.cache_hits, 3);
        assert_eq!(stats.cache_misses, 0);
        assert_eq!(stats.parse_errors.len(), 1);

        let (_, fp_rows) = store
            .query("SELECT value FROM meta WHERE key = 'sqlite_workspace_fp';")
            .unwrap();
        assert_eq!(fp_rows.len(), 1);

        let (_, parsed_err_rows) = store
            .query("SELECT file_path FROM parse_error_cache;")
            .unwrap();
        assert_eq!(parsed_err_rows.len(), 1);
    }

    // Fixing the syntax error clears parse_error_cache and updates module count to 3.
    fs::write(
        dir.path().join("tests/syntax_error.py"),
        "def fixed() -> int:\n    return 2\n",
    )
    .unwrap();
    {
        let mut store = FactStore::open(&db_str).unwrap();
        let stats = store.index(dir.path(), None, false).unwrap();
        assert_eq!(stats.parse_errors.len(), 0);
        assert_eq!(stats.table_counts.get("modules").copied(), Some(3));
        let (_, parsed_err_rows) = store
            .query("SELECT file_path FROM parse_error_cache;")
            .unwrap();
        assert_eq!(parsed_err_rows.len(), 0);
    }
}

#[test]
fn dead_symbols_scoping_keeps_test_callers_alive() {
    let dir = TempDir::new().unwrap();
    write_files(
        dir.path(),
        &[
            ("app/__init__.py", ""),
            (
                "app/helpers.py",
                "def used_by_tests() -> int:\n    return 1\n\ndef orphaned_in_app() -> int:\n    return 2\n",
            ),
            (
                "tests/test_helpers.py",
                "from app.helpers import used_by_tests\n\ndef non_test_helper() -> int:\n    return 3\n\ndef test_ok() -> None:\n    assert used_by_tests() == 1\n",
            ),
            (
                "rules.yaml",
                r"
rules:
  - id: app-dead-symbols
    kind: dead_symbols
    in_modules: ['app.**']
    exclude_modules: ['tests.**']
    entrypoint_packs: ['pytest']
    message: Unused app symbol.
",
            ),
        ],
    );

    let rules = load_rules(&dir.path().join("rules.yaml"), false).unwrap();
    let mut store = FactStore::open(":memory:").unwrap();
    store
        .index_with_options(dir.path(), None, IndexOptions::in_memory(false))
        .unwrap();
    let diags = evaluate_rules(&mut store, dir.path(), &rules).unwrap();
    assert_eq!(
        diags.len(),
        1,
        "expected only app.helpers:orphaned_in_app: {diags:?}"
    );
    assert_eq!(
        diags[0].primary_location.symbol.as_deref(),
        Some("app.helpers:orphaned_in_app")
    );
}

#[test]
fn dead_symbols_wildcard_import_downgrades_confidence() {
    let dir = TempDir::new().unwrap();
    write_files(
        dir.path(),
        &[
            ("pkg/__init__.py", "from .memory import *\n"),
            (
                "pkg/memory.py",
                "def unreferenced_fn() -> int:\n    return 99\n",
            ),
            (
                "pkg/clean.py",
                "def clean_dead_fn() -> int:\n    return 1\n",
            ),
            (
                "rules_high.yaml",
                r"
rules:
  - id: dead-high
    kind: dead_symbols
    entrypoint_packs: ['pytest']
    min_confidence: high
    downgrade_on_dynamic_escapes: true
    message: Dead symbol.
",
            ),
            (
                "rules_medium.yaml",
                r"
rules:
  - id: dead-medium
    kind: dead_symbols
    entrypoint_packs: ['pytest']
    min_confidence: medium
    downgrade_on_dynamic_escapes: true
    message: Dead symbol.
",
            ),
        ],
    );

    let high_rules = load_rules(&dir.path().join("rules_high.yaml"), false).unwrap();
    let med_rules = load_rules(&dir.path().join("rules_medium.yaml"), false).unwrap();

    let mut store = FactStore::open(":memory:").unwrap();
    store
        .index_with_options(dir.path(), None, IndexOptions::in_memory(false))
        .unwrap();

    let high_diags = evaluate_rules(&mut store, dir.path(), &high_rules).unwrap();
    assert_eq!(high_diags.len(), 1);
    assert_eq!(
        high_diags[0].primary_location.symbol.as_deref(),
        Some("pkg.clean:clean_dead_fn")
    );

    let med_diags = evaluate_rules(&mut store, dir.path(), &med_rules).unwrap();
    assert_eq!(med_diags.len(), 2);
    let mem_diag = med_diags
        .iter()
        .find(|d| d.primary_location.symbol.as_deref() == Some("pkg.memory:unreferenced_fn"))
        .unwrap();
    assert_eq!(mem_diag.confidence, "medium");
    assert_eq!(mem_diag.uncertainty.len(), 1);
}

#[test]
fn require_contract_ignore_lazy_and_disabled_bool_clauses() {
    let dir = TempDir::new().unwrap();
    write_files(
        dir.path(),
        &[
            ("app/__init__.py", ""),
            ("app/views/__init__.py", ""),
            ("app/views/page.py", "class View:\n    pass\n"),
            ("app/db.py", "class Model:\n    pass\n"),
            (
                "app/models_lazy.py",
                r"
from app.db import Model

class LazyModel(Model):
    def url(self):
        from app.views.page import View
        return View
",
            ),
            (
                "app/models_eager.py",
                r"
from app.db import Model
from app.views.page import View

class EagerModel(Model):
    def render(self, untyped):
        return View
",
            ),
            (
                "rules.yaml",
                r"
rules:
  - id: models-no-eager-views
    kind: require_contract
    where:
      symbol_kind: class
      inherits_from: 'app.db:Model'
    ignore_lazy: true
    require_all:
      require_typed_params: false
      require_return_annotation: false
    forbid:
      imports: ['app.views.**']
    message: Model must not eagerly import views.
",
            ),
        ],
    );

    let rules = load_rules(&dir.path().join("rules.yaml"), false).unwrap();
    let mut store = FactStore::open(":memory:").unwrap();
    store
        .index_with_options(dir.path(), None, IndexOptions::in_memory(false))
        .unwrap();
    let diags = evaluate_rules(&mut store, dir.path(), &rules).unwrap();
    assert_eq!(diags.len(), 1, "expected only EagerModel: {diags:?}");
    assert_eq!(
        diags[0].primary_location.symbol.as_deref(),
        Some("app.models_eager:EagerModel")
    );
}

#[test]
fn fastapi_auth_contract_matches_param_or_decorator_dependencies() {
    let dir = TempDir::new().unwrap();
    write_files(
        dir.path(),
        &[
            ("app/__init__.py", ""),
            ("app/auth.py", "class CurrentUser:\n    pass\n"),
            (
                "app/routes.py",
                r#"
from app.auth import CurrentUser

@router.post("/items")
def by_param(user: CurrentUser):
    return {}

@router.patch("/items", dependencies=[Depends(superuser)])
def by_decorator_kwarg():
    return {}

@router.delete("/items")
def unauthenticated():
    return {}
"#,
            ),
            (
                "rules.yaml",
                r"
rules:
  - id: mutating-routes-auth
    kind: require_contract
    where:
      decorated_with: ['router.post', 'router.patch', 'router.delete']
    require_any:
      has_parameter_annotation: ['CurrentUser', 'app.auth:CurrentUser']
      has_decorator_kwarg: ['dependencies']
    message: Route needs auth.
",
            ),
        ],
    );

    let rules = load_rules(&dir.path().join("rules.yaml"), false).unwrap();
    let mut store = FactStore::open(":memory:").unwrap();
    store
        .index_with_options(dir.path(), None, IndexOptions::in_memory(false))
        .unwrap();
    let diags = evaluate_rules(&mut store, dir.path(), &rules).unwrap();
    assert_eq!(diags.len(), 1, "expected only unauthenticated: {diags:?}");
    assert_eq!(
        diags[0].primary_location.symbol.as_deref(),
        Some("app.routes:unauthenticated")
    );
}

#[test]
fn dead_symbols_ignore_nested_functions_default_and_opt_out() {
    let dir = TempDir::new().unwrap();
    write_files(
        dir.path(),
        &[
            ("pkg/__init__.py", ""),
            (
                "pkg/mod.py",
                r"
from functools import partial

class Apps:
    def lazy_model_operation(self, func, *args):
        def apply_next_model(model):
            return model
        return partial(apply_next_model, args)

    def orphaned_method(self):
        return 1

def _json_bytes(obj):
    def unique_object(x):
        def deeper():
            return x
        return deeper
    return unique_object(obj)

async def async_outer():
    async def inner_async():
        return 42
    return await inner_async()

def orphaned_top():
    return 0
",
            ),
            (
                "pkg/main.py",
                r#"
from pkg.mod import Apps, _json_bytes, async_outer

if __name__ == "__main__":
    apps = Apps()
    Apps.lazy_model_operation(apps, lambda x: x)
    _json_bytes({})
    async_outer()
"#,
            ),
            (
                "rules_default.yaml",
                r"
rules:
  - id: dead-default
    kind: dead_symbols
    entrypoint_packs: ['cli-main']
    message: Unused symbol.
",
            ),
            (
                "rules_opt_in_explicit.yaml",
                r"
rules:
  - id: dead-explicit-true
    kind: dead_symbols
    entrypoint_packs: ['cli-main']
    ignore_nested_functions: true
    message: Unused symbol.
",
            ),
            (
                "rules_opt_out.yaml",
                r"
rules:
  - id: dead-explicit-false
    kind: dead_symbols
    entrypoint_packs: ['cli-main']
    ignore_nested_functions: false
    message: Unused symbol.
",
            ),
            (
                "rules_invalid.yaml",
                r"
rules:
  - id: dead-invalid
    kind: dead_symbols
    ignore_nested_functions: 'yes'
    message: Unused symbol.
",
            ),
        ],
    );

    assert!(load_rules(&dir.path().join("rules_invalid.yaml"), false).is_err());

    let default_rules = load_rules(&dir.path().join("rules_default.yaml"), false).unwrap();
    let true_rules = load_rules(&dir.path().join("rules_opt_in_explicit.yaml"), false).unwrap();
    let false_rules = load_rules(&dir.path().join("rules_opt_out.yaml"), false).unwrap();

    let mut store = FactStore::open(":memory:").unwrap();
    store
        .index_with_options(dir.path(), None, IndexOptions::in_memory(false))
        .unwrap();

    for rules in [&default_rules, &true_rules] {
        let diags = evaluate_rules(&mut store, dir.path(), rules).unwrap();
        let syms: Vec<&str> = diags
            .iter()
            .filter_map(|d| d.primary_location.symbol.as_deref())
            .collect();
        assert_eq!(
            syms,
            vec!["pkg.mod:Apps.orphaned_method", "pkg.mod:orphaned_top"],
            "nested closures should be ignored when ignore_nested_functions is enabled: {syms:?}"
        );
    }

    let opt_out_diags = evaluate_rules(&mut store, dir.path(), &false_rules).unwrap();
    let opt_out_syms: Vec<&str> = opt_out_diags
        .iter()
        .filter_map(|d| d.primary_location.symbol.as_deref())
        .collect();
    assert!(opt_out_syms.contains(&"pkg.mod:Apps.lazy_model_operation.apply_next_model"));
    assert!(opt_out_syms.contains(&"pkg.mod:_json_bytes.unique_object"));
    assert!(opt_out_syms.contains(&"pkg.mod:_json_bytes.unique_object.deeper"));
    assert!(opt_out_syms.contains(&"pkg.mod:async_outer.inner_async"));
    assert!(opt_out_syms.contains(&"pkg.mod:Apps.orphaned_method"));
    assert!(opt_out_syms.contains(&"pkg.mod:orphaned_top"));
}

#[test]
fn forbid_import_path_exclude_through_skips_hubs_keeps_direct_and_other_paths() {
    let dir = TempDir::new().unwrap();
    write_files(
        dir.path(),
        &[
            ("dlt/__init__.py", "from dlt.pipeline import run_pipeline\n"),
            (
                "dlt/pipeline/__init__.py",
                "from dlt.pipeline.runner import run_pipeline\n",
            ),
            (
                "dlt/pipeline/runner.py",
                "def run_pipeline():\n    return 1\n",
            ),
            ("dlt/facade/__init__.py", ""),
            (
                "dlt/facade/hub.py",
                "from dlt.pipeline.runner import run_pipeline\n",
            ),
            ("dlt/helpers/__init__.py", ""),
            (
                "dlt/helpers/bridge.py",
                "from dlt.pipeline.runner import run_pipeline\n",
            ),
            ("dlt/common/__init__.py", ""),
            ("dlt/common/destination/__init__.py", ""),
            ("dlt/common/destination/reference.py", "import dlt\n"),
            ("dlt/common/hub_bypass.py", "from dlt.facade import hub\n"),
            (
                "dlt/common/direct_bad.py",
                "from dlt.pipeline.runner import run_pipeline\n",
            ),
            (
                "dlt/common/transitive_bad.py",
                "from dlt.helpers.bridge import run_pipeline\n",
            ),
            (
                "rules_no_exclude.yaml",
                r"
rules:
  - id: common-no-pipeline
    kind: forbid_import_path
    from: ['dlt.common.**']
    to: ['dlt.pipeline.**']
    message: common must not depend on pipeline.
",
            ),
            (
                "rules_exclude_through.yaml",
                r"
rules:
  - id: common-no-pipeline
    kind: forbid_import_path
    from: ['dlt.common.**']
    to: ['dlt.pipeline.**']
    exclude_through: ['dlt', 'dlt.facade.**']
    message: common must not depend on pipeline.
",
            ),
            (
                "rules_direct_from_hub.yaml",
                r"
rules:
  - id: hub-direct-audit
    kind: forbid_import_path
    from: 'dlt'
    to: 'dlt.pipeline.**'
    exclude_through: 'dlt'
    message: direct imports from hub still audited.
",
            ),
            (
                "rules_invalid.yaml",
                r"
rules:
  - id: bad-exclude-through
    kind: forbid_import_path
    from: ['dlt.common.**']
    to: ['dlt.pipeline.**']
    exclude_through: 123
    message: invalid
",
            ),
        ],
    );

    assert!(load_rules(&dir.path().join("rules_invalid.yaml"), false).is_err());

    let no_ex_rules = load_rules(&dir.path().join("rules_no_exclude.yaml"), false).unwrap();
    let ex_rules = load_rules(&dir.path().join("rules_exclude_through.yaml"), false).unwrap();
    let hub_direct_rules =
        load_rules(&dir.path().join("rules_direct_from_hub.yaml"), false).unwrap();

    let mut store = FactStore::open(":memory:").unwrap();
    store
        .index_with_options(dir.path(), None, IndexOptions::in_memory(false))
        .unwrap();

    let baseline_diags = evaluate_rules(&mut store, dir.path(), &no_ex_rules).unwrap();
    let baseline_files: Vec<&str> = baseline_diags
        .iter()
        .map(|d| d.primary_location.file.as_str())
        .collect();
    assert!(baseline_files.contains(&"dlt/common/destination/reference.py"));
    assert!(baseline_files.contains(&"dlt/common/hub_bypass.py"));
    assert!(baseline_files.contains(&"dlt/common/direct_bad.py"));
    assert!(baseline_files.contains(&"dlt/common/transitive_bad.py"));

    let filtered_diags = evaluate_rules(&mut store, dir.path(), &ex_rules).unwrap();
    let filtered_files: Vec<&str> = filtered_diags
        .iter()
        .map(|d| d.primary_location.file.as_str())
        .collect();
    assert_eq!(
        filtered_files,
        vec!["dlt/common/direct_bad.py", "dlt/common/transitive_bad.py",],
        "expected only direct_bad and transitive_bad after excluding hubs: {filtered_diags:?}"
    );

    let hub_diags = evaluate_rules(&mut store, dir.path(), &hub_direct_rules).unwrap();
    assert_eq!(
        hub_diags.len(),
        1,
        "direct import from excluded hub should still be audited: {hub_diags:?}"
    );
    assert_eq!(hub_diags[0].primary_location.file, "dlt/__init__.py");
}
