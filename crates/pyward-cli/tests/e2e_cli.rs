#![allow(
    clippy::unwrap_used,
    reason = "CLI e2e tests unwrap fixture setup and assertions"
)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use regex::Regex;
use serde_json::Value;
use tempfile::TempDir;

fn pyward_bin() -> &'static str {
    env!("CARGO_BIN_EXE_pyward")
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

#[test]
fn version_help_and_presets_work() {
    let ver = Command::new(pyward_bin())
        .arg("--version")
        .output()
        .unwrap();
    assert_eq!(ver.status.code(), Some(0));
    let ver_str = String::from_utf8_lossy(&ver.stdout);
    assert!(
        ver_str.contains(env!("CARGO_PKG_VERSION")),
        "got: {ver_str}"
    );

    let help = Command::new(pyward_bin()).output().unwrap();
    assert_eq!(help.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&help.stdout).contains("Usage: pyward"));

    let presets = Command::new(pyward_bin())
        .args(["presets", "--json"])
        .output()
        .unwrap();
    assert_eq!(presets.status.code(), Some(0));
    let parsed: Value = serde_json::from_slice(&presets.stdout).unwrap();
    assert!(parsed["presets"]["call_contract"].is_object());
    assert!(parsed["presets"]["require_contract"].is_object());
    assert!(parsed["tier2_escape_hatch"].is_string());
}

#[test]
fn facts_json_and_sql_subcommands_work() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("pkg")).unwrap();
    fs::write(root.join("pkg/__init__.py"), "").unwrap();
    fs::write(
        root.join("pkg/app.py"),
        "def greet(name: str) -> str:\n    return name\n",
    )
    .unwrap();

    let out = Command::new(pyward_bin())
        .arg("facts")
        .arg(root)
        .args(["--db", ":memory:", "--json"])
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stats: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(stats["total_files"], 2);
    assert_eq!(stats["table_counts"]["modules"], 2);

    let db_file = root.join(".pyward/cache.sqlite");
    let sql_out = Command::new(pyward_bin())
        .arg("facts")
        .arg(root)
        .arg("--db")
        .arg(&db_file)
        .args(["--sql", "SELECT COUNT(*) AS n FROM modules", "--json"])
        .output()
        .unwrap();
    assert_eq!(sql_out.status.code(), Some(0));
    let sql_json: Value = serde_json::from_slice(&sql_out.stdout).unwrap();
    assert_eq!(sql_json["columns"], serde_json::json!(["n"]));
    assert_eq!(sql_json["rows"][0]["n"], 2);

    let write_sql_out = Command::new(pyward_bin())
        .arg("facts")
        .arg(root)
        .args(["--db", ":memory:", "--sql", "DELETE FROM modules"])
        .output()
        .unwrap();
    assert_eq!(write_sql_out.status.code(), Some(2));
}

#[test]
fn test_rules_runs_examples_and_companion_files() {
    let examples_dir = repo_root().join("examples/rules");
    let out = Command::new(pyward_bin())
        .arg("test-rules")
        .arg(&examples_dir)
        .arg("--json")
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["total"], 40);
    assert_eq!(report["passed"], 40);
    assert_eq!(report["failed"], 0);

    let dir = TempDir::new().unwrap();
    fs::write(
        dir.path().join("boundary.yaml"),
        "id: r1\nkind: forbid_usage\ntargets: [os.system]\nmessage: No os.system.\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("boundary_test.yaml"),
        r#"
rule_tests:
  r1:
    pass:
      - name: clean
        files:
          a.py: "x = 1\n"
    fail:
      - name: expects_missing_violation
        files:
          a.py: "x = 2\n"
"#,
    )
    .unwrap();
    let fail_out = Command::new(pyward_bin())
        .arg("test-rules")
        .arg(dir.path().join("boundary.yaml"))
        .output()
        .unwrap();
    assert_eq!(fail_out.status.code(), Some(1));
}

#[test]
fn check_sarif_fail_on_and_git_diff_end_to_end() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();

    let git = |args: &[&str]| {
        let out = Command::new("git")
            .arg("-C")
            .arg(root)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    };

    git(&["init", "-b", "main"]);
    git(&["config", "user.name", "Pyward Test"]);
    git(&["config", "user.email", "test@example.com"]);

    fs::create_dir_all(root.join("pkg")).unwrap();
    fs::create_dir_all(root.join(".pyward/rules")).unwrap();
    fs::write(root.join("pkg/__init__.py"), "").unwrap();
    fs::write(root.join("pkg/web.py"), "def route(): pass\n").unwrap();
    fs::write(root.join("pkg/core.py"), "import pkg.web\n").unwrap();
    fs::write(
        root.join(".pyward/rules/arch.yaml"),
        r"
rules:
  - id: core-to-web
    severity: warning
    kind: forbid_import_path
    from: [pkg.core*]
    to: [pkg.web]
    message: Keep web out of core.
",
    )
    .unwrap();

    git(&["add", "."]);
    git(&["commit", "-m", "initial"]);

    // Existing warning with default --fail-on error returns 0, while --fail-on warning returns 1.
    let warn_only = Command::new(pyward_bin())
        .arg("check")
        .arg(root)
        .args(["--format", "text"])
        .output()
        .unwrap();
    assert_eq!(warn_only.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&warn_only.stdout).contains("core-to-web"));

    let sarif_out = Command::new(pyward_bin())
        .arg("check")
        .arg(root)
        .args(["--format", "sarif", "--fail-on", "warning"])
        .output()
        .unwrap();
    assert_eq!(sarif_out.status.code(), Some(1));
    let sarif: Value = serde_json::from_slice(&sarif_out.stdout).unwrap();
    assert!(
        sarif["$schema"]
            .as_str()
            .unwrap_or_default()
            .contains("sarif")
    );
    assert_eq!(sarif["version"], "2.1.0");
    assert_eq!(
        sarif["runs"][0]["tool"]["driver"]["rules"][0]["id"],
        "core-to-web"
    );
    assert_eq!(sarif["runs"][0]["results"][0]["ruleId"], "core-to-web");
    assert!(sarif["runs"][0]["results"][0]["codeFlows"].is_array());

    // Shift line numbers in pkg/core.py without adding a new violation -> --diff main filters it out!
    fs::write(
        root.join("pkg/core.py"),
        "# comment shifted line\n\nimport pkg.web\n",
    )
    .unwrap();
    let diff_clean = Command::new(pyward_bin())
        .arg("check")
        .arg(root)
        .args(["--diff", "main", "--fail-on", "warning", "--format", "json"])
        .output()
        .unwrap();
    assert_eq!(
        diff_clean.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&diff_clean.stdout),
        String::from_utf8_lossy(&diff_clean.stderr)
    );
    let diff_json: Value = serde_json::from_slice(&diff_clean.stdout).unwrap();
    assert_eq!(diff_json["tool_version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(diff_json["diff_base"], "main");
    assert_eq!(diff_json["diagnostics"].as_array().unwrap().len(), 0);

    // Add a NEW violation relative to main -> --diff main catches only the new violation and exits 1.
    fs::write(root.join("pkg/core_new.py"), "import pkg.web\n").unwrap();
    let diff_dirty = Command::new(pyward_bin())
        .arg("check")
        .arg(root)
        .args(["--diff", "main", "--fail-on", "warning", "--format", "json"])
        .output()
        .unwrap();
    assert_eq!(diff_dirty.status.code(), Some(1));
    let dirty_json: Value = serde_json::from_slice(&diff_dirty.stdout).unwrap();
    assert_eq!(dirty_json["diagnostics"].as_array().unwrap().len(), 1);
    assert_eq!(
        dirty_json["diagnostics"][0]["primary_location"]["file"],
        "pkg/core_new.py"
    );
    let hop = &dirty_json["diagnostics"][0]["witness_path"][0];
    assert_eq!(hop["hop"], 1);
    assert!(hop["kind"].is_string());
    assert!(hop["snippet"].is_string());

    // Invalid base ref returns exit code 2.
    let bad_diff = Command::new(pyward_bin())
        .arg("check")
        .arg(root)
        .args(["--diff", "nonexistent-ref-xyz"])
        .output()
        .unwrap();
    assert_eq!(bad_diff.status.code(), Some(2));
}

#[test]
fn check_test_rules_facts_and_presets_edge_cases() {
    // Plain text presets & facts modes
    let presets_txt = Command::new(pyward_bin()).arg("presets").output().unwrap();
    assert_eq!(presets_txt.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&presets_txt.stdout).contains("call_contract"));

    // Invalid facts path returns exit 2
    let bad_facts = Command::new(pyward_bin())
        .args(["facts", "/nonexistent/pyward/path/xyz"])
        .output()
        .unwrap();
    assert_eq!(bad_facts.status.code(), Some(2));

    // test-rules with no default .pyward/rules exits 2 cleanly instead of parsing repo CI/pre-commit YAML.
    let empty_repo = TempDir::new().unwrap();
    fs::create_dir_all(empty_repo.path().join(".github/workflows")).unwrap();
    fs::write(
        empty_repo.path().join(".pre-commit-config.yaml"),
        "repos: []\n",
    )
    .unwrap();
    fs::write(
        empty_repo.path().join(".github/workflows/ci.yml"),
        "name: CI\n",
    )
    .unwrap();
    let no_rules = Command::new(pyward_bin())
        .current_dir(empty_repo.path())
        .arg("test-rules")
        .output()
        .unwrap();
    assert_eq!(no_rules.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&no_rules.stderr).contains("No rule directory found"));

    // Nested monorepo **/.pyward/rules discovery without root .pyward/rules
    let mono = TempDir::new().unwrap();
    fs::create_dir_all(mono.path().join("services/api/.pyward/rules")).unwrap();
    fs::write(mono.path().join(".pre-commit-config.yaml"), "repos: []\n").unwrap();
    fs::write(
        mono.path().join("services/api/.pyward/rules/api.yaml"),
        r#"
id: no-eval
kind: forbid_usage
targets: [eval]
message: Do not use eval.
tests:
  pass:
    - name: ok
      files:
        a.py: "x = 1\n"
  fail:
    - name: bad
      files:
        a.py: "x = eval('1')\n"
"#,
    )
    .unwrap();
    let mono_ok = Command::new(pyward_bin())
        .current_dir(mono.path())
        .args(["test-rules", "--json"])
        .output()
        .unwrap();
    assert_eq!(
        mono_ok.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&mono_ok.stderr)
    );
    let mono_json: Value = serde_json::from_slice(&mono_ok.stdout).unwrap();
    assert_eq!(mono_json["total"], 2);
    assert_eq!(mono_json["passed"], 2);

    // Repeatable --rules (CWD-relative against external root), --source-root, --rebuild, clean exit 0,
    // parse error warning, and error code 2 paths (missing rules, duplicate rule ID, SQL error).
    let ext = TempDir::new().unwrap();
    let ext_root = ext.path();
    fs::create_dir_all(ext_root.join("custom_src/app")).unwrap();
    fs::write(ext_root.join("custom_src/app/__init__.py"), "").unwrap();
    fs::write(ext_root.join("custom_src/app/ok.py"), "x = 1\n").unwrap();
    fs::write(ext_root.join("custom_src/app/broken.py"), "def broken(:\n").unwrap();

    let caller_dir = TempDir::new().unwrap();
    fs::write(
        caller_dir.path().join("r1.yaml"),
        "id: clean-rule\nkind: forbid_usage\ntargets: [os.system]\nmessage: No os.system.\n",
    )
    .unwrap();
    fs::write(
        caller_dir.path().join("r2.yaml"),
        "id: clean-sql\nmessage: No eval.\nquery: SELECT m.file_path, r.line, r.col, 'err' AS message FROM refs r JOIN modules m ON m.id = r.from_module_id WHERE r.to_symbol_id = 'eval'\n",
    )
    .unwrap();

    let clean_check = Command::new(pyward_bin())
        .current_dir(caller_dir.path())
        .arg("check")
        .arg(ext_root)
        .args([
            "--rules",
            "r1.yaml",
            "--rules",
            "r2.yaml",
            "--source-root",
            "custom_src",
            "--rebuild",
        ])
        .output()
        .unwrap();
    assert_eq!(clean_check.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&clean_check.stderr).contains("warning:"));

    let facts_txt = Command::new(pyward_bin())
        .arg("facts")
        .arg(ext_root)
        .args([
            "--source-root",
            "custom_src",
            "--rebuild",
            "--db",
            ":memory:",
        ])
        .output()
        .unwrap();
    assert_eq!(facts_txt.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&facts_txt.stdout).contains("pyward facts indexed 3 files"));

    let missing_rules = Command::new(pyward_bin())
        .arg("check")
        .arg(ext_root)
        .output()
        .unwrap();
    assert_eq!(missing_rules.status.code(), Some(2));

    let dup_rules = Command::new(pyward_bin())
        .current_dir(caller_dir.path())
        .arg("check")
        .arg(ext_root)
        .args(["--rules", "r1.yaml", "--rules", "r1.yaml"])
        .output()
        .unwrap();
    assert_eq!(dup_rules.status.code(), Some(2));

    fs::write(
        caller_dir.path().join("bad_sql.yaml"),
        "id: bad-sql\nmessage: m\nquery: SELECT * FROM non_existent_table\n",
    )
    .unwrap();
    let sql_err = Command::new(pyward_bin())
        .current_dir(caller_dir.path())
        .arg("check")
        .arg(ext_root)
        .args(["--rules", "bad_sql.yaml"])
        .output()
        .unwrap();
    assert_eq!(sql_err.status.code(), Some(2));
}

#[test]
fn pre_commit_hook_manifest_matches_python_and_rule_yaml() {
    let manifest = fs::read_to_string(repo_root().join(".pre-commit-hooks.yaml")).unwrap();
    let mut file_patterns = Vec::new();
    for line in manifest.lines() {
        let trimmed = line.trim();
        if let Some(pat) = trimmed.strip_prefix("files:") {
            file_patterns.push(pat.trim().to_owned());
        }
    }
    assert_eq!(file_patterns.len(), 2);

    let check_re = Regex::new(&file_patterns[0]).unwrap();
    assert!(check_re.is_match("pkg/mod.py"));
    assert!(check_re.is_match("pkg/mod.pyi"));
    assert!(check_re.is_match(".pyward/rules/boundary.yaml"));
    assert!(check_re.is_match("services/api/.pyward/rules/a.yml"));
    assert!(!check_re.is_match("README.md"));

    let test_rules_re = Regex::new(&file_patterns[1]).unwrap();
    assert!(test_rules_re.is_match(".pyward/rules/boundary.yaml"));
    assert!(!test_rules_re.is_match("pkg/mod.py"));
}

#[test]
fn check_then_facts_sql_transitions_lazily_on_disk() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("pkg")).unwrap();
    fs::write(root.join("pkg/__init__.py"), "").unwrap();
    fs::write(root.join("pkg/a.py"), "def ok():\n    return 1\n").unwrap();
    fs::write(root.join("pkg/b.py"), "import pkg.a\n").unwrap();
    fs::create_dir_all(root.join(".pyward/rules")).unwrap();
    fs::write(
        root.join(".pyward/rules/r.yaml"),
        "id: no-a\nkind: forbid_import_path\nfrom: [pkg.b]\nto: [pkg.a]\nmessage: m\n",
    )
    .unwrap();

    let check_out = Command::new(pyward_bin())
        .arg("check")
        .arg(root)
        .args(["--format", "json"])
        .output()
        .unwrap();
    assert_eq!(check_out.status.code(), Some(1));

    let facts_out = Command::new(pyward_bin())
        .arg("facts")
        .arg(root)
        .args(["--sql", "SELECT COUNT(*) AS n FROM modules", "--json"])
        .output()
        .unwrap();
    assert_eq!(
        facts_out.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&facts_out.stderr)
    );
    let facts_json: Value = serde_json::from_slice(&facts_out.stdout).unwrap();
    assert_eq!(facts_json["rows"][0]["n"], 3);
}

#[test]
fn nested_pyproject_auto_discovery_and_exclude_filtering() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();

    fs::create_dir_all(root.join(".agents/skills")).unwrap();
    fs::write(
        root.join(".agents/skills/helper.py"),
        "import os\nX = os.getenv('SECRET')\n",
    )
    .unwrap();
    fs::create_dir_all(root.join("backend/app")).unwrap();
    fs::create_dir_all(root.join("backend/tests")).unwrap();
    fs::write(
        root.join("backend/pyproject.toml"),
        "[project]\nname = 'app'\n",
    )
    .unwrap();
    fs::write(root.join("backend/app/__init__.py"), "").unwrap();
    fs::write(root.join("backend/app/db.py"), "def q():\n    return 1\n").unwrap();
    fs::write(
        root.join("backend/app/main.py"),
        "from app.db import q\n\ndef run():\n    return q()\n",
    )
    .unwrap();
    fs::write(root.join("backend/tests/test_db.py"), "import os\n").unwrap();

    // Auto-discovers backend/ via unique nested pyproject.toml, skips .agents/, and honors --exclude.
    let facts_out = Command::new(pyward_bin())
        .arg("facts")
        .arg(root)
        .args([
            "--db",
            ":memory:",
            "--exclude",
            "backend/tests/**",
            "--json",
        ])
        .output()
        .unwrap();
    assert_eq!(
        facts_out.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&facts_out.stderr)
    );
    let facts_json: Value = serde_json::from_slice(&facts_out.stdout).unwrap();
    assert_eq!(facts_json["total_files"], 3);
    assert_eq!(facts_json["table_counts"]["imports"], 1);
    assert!(
        !String::from_utf8_lossy(&facts_out.stderr).contains("hint:"),
        "unexpected hint when auto-discovery succeeded: {}",
        String::from_utf8_lossy(&facts_out.stderr)
    );

    // Also verify `[tool.pyward]` in root pyproject.toml controls `source_roots` and `exclude`.
    fs::write(
        root.join("pyproject.toml"),
        "[tool.pyward]\nsource_roots = [\"backend\"]\nexclude = [\"backend/tests/**\"]\n",
    )
    .unwrap();
    let cfg_out = Command::new(pyward_bin())
        .arg("facts")
        .arg(root)
        .args(["--db", ":memory:", "--json"])
        .output()
        .unwrap();
    assert_eq!(cfg_out.status.code(), Some(0));
    let cfg_json: Value = serde_json::from_slice(&cfg_out.stdout).unwrap();
    assert_eq!(cfg_json["total_files"], 3);
    assert_eq!(cfg_json["table_counts"]["imports"], 1);
}

#[test]
fn anti_cheating_three_mode_suppression_enforcement() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("pkg")).unwrap();
    fs::write(root.join("pkg/__init__.py"), "").unwrap();
    fs::write(
        root.join("pkg/app.py"),
        r#"
from os import getenv

def bad_default():
    # pyward: ignore[no-env-default] -- bypass attempt
    return getenv("A")

def bad_missing_reason():
    # pyward: ignore[no-env-optin]
    return getenv("B")

def ok_reasoned():
    # pyward: ignore[no-env-optin] -- approved legacy adapter
    return getenv("C")
"#,
    )
    .unwrap();
    fs::write(
        root.join("rules.yaml"),
        r"
rules:
  - id: no-env-default
    kind: forbid_usage
    targets: ['os:getenv']
    forbid_in: ['pkg.**']
    message: Disallow direct getenv by default.
  - id: no-env-optin
    kind: forbid_usage
    targets: ['os:getenv']
    forbid_in: ['pkg.**']
    allow_inline_ignore: true
    require_ignore_reason: true
    message: Disallow direct getenv unless documented.
",
    )
    .unwrap();

    let out = Command::new(pyward_bin())
        .arg("check")
        .arg(root)
        .args([
            "--rules",
            "rules.yaml",
            "--db",
            ":memory:",
            "--format",
            "json",
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let payload: Value = serde_json::from_slice(&out.stdout).unwrap();
    let diags = payload["diagnostics"].as_array().unwrap();

    let default_hits: Vec<&Value> = diags
        .iter()
        .filter(|d| d["rule_id"] == "no-env-default")
        .collect();
    assert_eq!(
        default_hits.len(),
        3,
        "default allow_inline_ignore=false must reject ignores"
    );

    let optin_hits: Vec<&Value> = diags
        .iter()
        .filter(|d| d["rule_id"] == "no-env-optin")
        .collect();
    // bad_default (wrong rule id), bad_missing_reason (missing -- <reason>), NOT ok_reasoned
    assert_eq!(optin_hits.len(), 2, "got optin hits: {optin_hits:?}");
}

#[test]
fn aliased_reexported_sql_and_env_guardrails_with_diff_ratchet() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();

    fs::create_dir_all(root.join("app/db")).unwrap();
    fs::write(
        root.join("app/db/__init__.py"),
        "from sqlalchemy import text as raw_sql\n",
    )
    .unwrap();
    fs::write(root.join("app/__init__.py"), "").unwrap();
    fs::write(
        root.join("app/service.py"),
        "def baseline_ok() -> int:\n    return 1\n",
    )
    .unwrap();
    fs::write(
        root.join("rules.yaml"),
        r"
rules:
  - id: no-fstring-sql
    kind: call_contract
    targets: ['sqlalchemy:text']
    forbid_arg_kinds: ['fstring', 'str_format']
    message: Do not interpolate SQL strings.
  - id: no-env-in-service
    kind: forbid_usage
    targets: ['os:getenv']
    forbid_in: ['app.service']
    message: Do not call getenv in service layer.
",
    )
    .unwrap();

    assert!(
        Command::new("git")
            .args(["-C", root.to_str().unwrap(), "init"])
            .output()
            .unwrap()
            .status
            .success()
    );
    assert!(
        Command::new("git")
            .args([
                "-C",
                root.to_str().unwrap(),
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@e",
                "add",
                ".",
            ])
            .output()
            .unwrap()
            .status
            .success()
    );
    assert!(
        Command::new("git")
            .args([
                "-C",
                root.to_str().unwrap(),
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@e",
                "commit",
                "-m",
                "init",
            ])
            .output()
            .unwrap()
            .status
            .success()
    );

    fs::write(
        root.join("app/service.py"),
        r#"
from os import getenv as peek_env
from app.db import raw_sql as exec_text

def sneaky(uid: str):
    key = peek_env("API_KEY")
    return exec_text(f"SELECT '{key}' FROM t WHERE id = {uid}")
"#,
    )
    .unwrap();

    let out = Command::new(pyward_bin())
        .arg("check")
        .arg(root)
        .args([
            "--rules",
            "rules.yaml",
            "--db",
            ":memory:",
            "--diff",
            "HEAD",
            "--format",
            "json",
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let payload: Value = serde_json::from_slice(&out.stdout).unwrap();
    let rule_ids: Vec<&str> = payload["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["rule_id"].as_str().unwrap())
        .collect();
    assert!(rule_ids.contains(&"no-fstring-sql"), "got: {rule_ids:?}");
    assert!(rule_ids.contains(&"no-env-in-service"), "got: {rule_ids:?}");
}

#[test]
fn django_unittest_and_custom_entrypoint_packs_e2e() {
    let presets = Command::new(pyward_bin())
        .args(["presets", "--json"])
        .output()
        .unwrap();
    assert_eq!(presets.status.code(), Some(0));
    let preset_json: Value = serde_json::from_slice(&presets.stdout).unwrap();
    let packs: Vec<&str> = preset_json["presets"]["dead_symbols"]["builtin_packs"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(packs.contains(&"django"), "got: {packs:?}");
    assert!(packs.contains(&"unittest"), "got: {packs:?}");

    let dir = TempDir::new().unwrap();
    let root = dir.path();
    fs::write(
        root.join("pyproject.toml"),
        "[tool.pyward.entrypoint_packs]\nai-tools = [\"tool\"]\n",
    )
    .unwrap();
    fs::create_dir_all(root.join("app")).unwrap();
    fs::write(root.join("app/__init__.py"), "").unwrap();
    fs::write(
        root.join("app/models.py"),
        "from django.db import models\nclass Item(models.Model):\n    pass\n",
    )
    .unwrap();
    fs::write(
        root.join("app/tools.py"),
        "@tool\ndef run_tool():\n    return 1\n\ndef dead_helper():\n    return 2\n",
    )
    .unwrap();
    fs::write(
        root.join("app/test_item.py"),
        "import unittest\nclass ItemTests(unittest.TestCase):\n    def test_ok(self):\n        pass\n",
    )
    .unwrap();
    fs::create_dir_all(root.join(".pyward/rules")).unwrap();
    fs::write(
        root.join(".pyward/rules/dead.yaml"),
        "id: dead-check\nkind: dead_symbols\nentrypoint_packs: [django, unittest, ai-tools]\nmessage: Unused.\n",
    )
    .unwrap();

    let check_out = Command::new(pyward_bin())
        .arg("check")
        .arg(root)
        .args(["--db", ":memory:", "--format", "json"])
        .output()
        .unwrap();
    assert_eq!(check_out.status.code(), Some(1));
    let check_json: Value = serde_json::from_slice(&check_out.stdout).unwrap();
    let diags = check_json["diagnostics"].as_array().unwrap();
    assert_eq!(diags.len(), 1, "expected 1 dead symbol: {diags:?}");
    assert_eq!(
        diags[0]["primary_location"]["symbol"].as_str(),
        Some("app.tools:dead_helper")
    );

    let facts_out = Command::new(pyward_bin())
        .arg("facts")
        .arg(root)
        .args([
            "--db",
            ":memory:",
            "--sql",
            "SELECT DISTINCT pack FROM entrypoints ORDER BY pack",
            "--json",
        ])
        .output()
        .unwrap();
    assert_eq!(facts_out.status.code(), Some(0));
    let facts_json: Value = serde_json::from_slice(&facts_out.stdout).unwrap();
    let sql_packs: Vec<&str> = facts_json["rows"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|r| r["pack"].as_str())
        .collect();
    assert!(sql_packs.contains(&"django"), "got: {sql_packs:?}");
    assert!(sql_packs.contains(&"unittest"), "got: {sql_packs:?}");
    assert!(sql_packs.contains(&"ai-tools"), "got: {sql_packs:?}");
}
