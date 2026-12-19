use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Args, CommandFactory, Parser, Subcommand, ValueEnum};
use pyward_core::diagnostics::{format_json, format_sarif, format_text};
use pyward_core::diffing::filter_diff_diagnostics_with_excludes;
use pyward_core::discovery::suggest_source_root_hint;
use pyward_core::engine::{evaluate_rules, required_workspace_slices};
use pyward_core::entrypoints::populate_entrypoints;
use pyward_core::error::PywardError;
use pyward_core::rule_tester::run_rule_tests;
use pyward_core::rules::{
    RuleSpec, capability_boundaries_json, load_rules, preset_capabilities_json,
};
use pyward_core::store::{FactStore, IndexOptions};
use serde_json::{Map, Value, json};

#[derive(Debug, Parser)]
#[command(
    name = "pyward",
    version = env!("CARGO_PKG_VERSION"),
    about = "Cross-file semantic and architectural custom rule engine for Python."
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Run configured rules against a Python codebase.
    Check(CheckArgs),
    /// Run inline pass/fail fixture tests embedded in rule definitions.
    TestRules(TestRulesArgs),
    /// Show supported Tier 1 rule presets and static capability boundaries.
    Presets(PresetsArgs),
    /// Extract and inspect the relational fact database for a Python project.
    Facts(FactsArgs),
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum OutputFormat {
    Text,
    Json,
    Sarif,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum FailOnSeverity {
    Error,
    Warning,
    Info,
}

impl FailOnSeverity {
    const fn rank(self) -> u8 {
        match self {
            Self::Info => 1,
            Self::Warning => 2,
            Self::Error => 3,
        }
    }
}

fn severity_rank(sev: &str) -> u8 {
    match sev {
        "info" => 1,
        "warning" => 2,
        "error" => 3,
        _ => 0,
    }
}

#[derive(Debug, Args)]
struct CheckArgs {
    /// Root directory of the Python project to analyze (default: '.').
    #[arg(default_value = ".")]
    path: PathBuf,
    /// Rule YAML file or directory (repeatable; default: <path>/.pyward/rules).
    #[arg(long = "rules", value_name = "PATH")]
    rules_paths: Vec<PathBuf>,
    /// Path to the SQLite database file (default: <path>/.pyward/cache.sqlite).
    #[arg(long)]
    db: Option<String>,
    /// Explicit source root directory relative to project root (repeatable).
    #[arg(long = "source-root", value_name = "PATH")]
    source_roots: Vec<PathBuf>,
    /// Glob pattern of relative files or directories to exclude (repeatable).
    #[arg(long = "exclude", value_name = "GLOB")]
    excludes: Vec<String>,
    /// Ignore cached file facts and perform a full re-parse and re-link.
    #[arg(long)]
    rebuild: bool,
    /// Only report violations newly introduced relative to `BASE_REF` (ratchet mode; evaluates current rules against both `BASE_REF` and `HEAD` — run without `--diff` when rule YAML changes).
    #[arg(long, value_name = "BASE_REF")]
    diff: Option<String>,
    /// Output format (default: text).
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    format: OutputFormat,
    /// Minimum severity that causes a non-zero exit code (default: error).
    #[arg(long = "fail-on", value_enum, default_value_t = FailOnSeverity::Error)]
    fail_on: FailOnSeverity,
}

#[derive(Debug, Args)]
struct TestRulesArgs {
    /// Path to a rule file or directory (default: .pyward/rules or nested **/.pyward/rules).
    rules_path: Option<PathBuf>,
    /// Emit structured JSON output.
    #[arg(long = "json")]
    as_json: bool,
}

#[derive(Debug, Args)]
struct PresetsArgs {
    /// Emit structured JSON output.
    #[arg(long = "json")]
    as_json: bool,
}

#[derive(Debug, Args)]
struct FactsArgs {
    /// Root directory of the Python project to index (default: '.').
    #[arg(default_value = ".")]
    path: PathBuf,
    /// Path to the SQLite database file (default: <path>/.pyward/cache.sqlite).
    #[arg(long)]
    db: Option<String>,
    /// Explicit source root directory relative to project root (repeatable).
    #[arg(long = "source-root", value_name = "PATH")]
    source_roots: Vec<PathBuf>,
    /// Glob pattern of relative files or directories to exclude (repeatable).
    #[arg(long = "exclude", value_name = "GLOB")]
    excludes: Vec<String>,
    /// Ignore cached file facts and perform a full re-parse and re-link.
    #[arg(long)]
    rebuild: bool,
    /// Emit structured JSON output.
    #[arg(long = "json")]
    as_json: bool,
    /// Run a read-only SQL query against the indexed fact database.
    #[arg(long)]
    sql: Option<String>,
}

fn format_sql_cell(value: &Value) -> String {
    match value {
        Value::Null => "NULL".to_owned(),
        Value::String(s) => s.clone(),
        Value::Bool(b) => if *b { "True" } else { "False" }.to_owned(),
        other => other.to_string(),
    }
}

fn run_facts(args: &FactsArgs) -> i32 {
    let Ok(root) = std::fs::canonicalize(&args.path) else {
        eprintln!(
            "error: project path is not a directory: {}",
            args.path.display()
        );
        return 2;
    };
    if !root.is_dir() {
        eprintln!("error: project path is not a directory: {}", root.display());
        return 2;
    }

    let db_path = match &args.db {
        Some(db) => db.clone(),
        None => root
            .join(".pyward")
            .join("cache.sqlite")
            .to_string_lossy()
            .into_owned(),
    };

    let mut store = match FactStore::open(&db_path) {
        Ok(store) => store,
        Err(exc) => {
            eprintln!("error: {exc}");
            return 2;
        }
    };

    let source_roots_slice: Option<&[PathBuf]> = if args.source_roots.is_empty() {
        None
    } else {
        Some(&args.source_roots)
    };

    let mut stats = match store.index_with_options(
        &root,
        source_roots_slice,
        IndexOptions::full(args.rebuild).with_excludes(args.excludes.clone()),
    ) {
        Ok(stats) => stats,
        Err(exc) => {
            eprintln!("error: {exc}");
            return 2;
        }
    };
    if args.source_roots.is_empty()
        && let Some(ws) = store.workspace()
        && let Some(hint) = suggest_source_root_hint(&root, ws)
    {
        eprintln!("hint: {hint}");
    }

    if let Err(exc) = populate_entrypoints(&mut store, &root, None) {
        eprintln!("error: {exc}");
        return 2;
    }
    if let Ok(counts) = store.get_table_counts() {
        stats.table_counts = counts;
    }

    if let Some(sql) = &args.sql {
        let (columns, rows) = match store.query(sql) {
            Ok(res) => res,
            Err(exc) => {
                eprintln!("sql error: {exc}");
                return 2;
            }
        };

        if args.as_json {
            let records: Vec<Value> = rows
                .into_iter()
                .map(|row| {
                    let mut map = Map::new();
                    for (col, val) in columns.iter().zip(row) {
                        map.insert(col.clone(), val);
                    }
                    Value::Object(map)
                })
                .collect();
            let payload = json!({
                "columns": columns,
                "rows": records,
            });
            match serde_json::to_string_pretty(&payload) {
                Ok(text) => println!("{text}"),
                Err(exc) => {
                    eprintln!("error: {exc}");
                    return 2;
                }
            }
        } else {
            if !columns.is_empty() {
                let header = columns.join(" | ");
                let width = header.len().max(3);
                println!("{header}");
                println!("{}", "-".repeat(width));
            }
            for row in &rows {
                let rendered: Vec<String> = row.iter().map(format_sql_cell).collect();
                println!("{}", rendered.join(" | "));
            }
            println!("({} rows)", rows.len());
        }
        return 0;
    }

    if args.as_json {
        match serde_json::to_string_pretty(&stats) {
            Ok(text) => println!("{text}"),
            Err(exc) => {
                eprintln!("error: {exc}");
                return 2;
            }
        }
        return 0;
    }

    println!(
        "pyward facts indexed {} files in {:.2} ms",
        stats.total_files, stats.elapsed_ms
    );
    println!(
        "cache: {} hits, {} misses, {} deleted",
        stats.cache_hits, stats.cache_misses, stats.deleted_files
    );
    println!("db: {}", stats.db_path);
    println!("tables:");
    for (table, count) in &stats.table_counts {
        println!("  {table}: {count}");
    }
    let status_parts: Vec<String> = ["resolved", "external", "dynamic", "unresolved"]
        .iter()
        .map(|k| {
            format!(
                "{k}={}",
                stats.ref_status_counts.get(*k).copied().unwrap_or(0)
            )
        })
        .collect();
    println!("refs status: {}", status_parts.join(", "));
    if !stats.parse_errors.is_empty() {
        eprintln!("parse errors ({}):", stats.parse_errors.len());
        for err in &stats.parse_errors {
            eprintln!("  {err}");
        }
    }
    0
}

fn run_check(args: &CheckArgs) -> i32 {
    let Ok(root) = std::fs::canonicalize(&args.path) else {
        eprintln!(
            "error: project path is not a directory: {}",
            args.path.display()
        );
        return 2;
    };
    if !root.is_dir() {
        eprintln!("error: project path is not a directory: {}", root.display());
        return 2;
    }

    let rule_paths: Vec<PathBuf> = if args.rules_paths.is_empty() {
        let default_rules = root.join(".pyward").join("rules");
        if !default_rules.exists() {
            eprintln!(
                "error: no rules path provided and default '{}' does not exist.",
                default_rules.display()
            );
            return 2;
        }
        vec![default_rules]
    } else {
        args.rules_paths
            .iter()
            .map(|p| {
                if p.is_absolute() {
                    p.clone()
                } else {
                    let joined = root.join(p);
                    if joined.exists() || !p.exists() {
                        joined
                    } else {
                        p.clone()
                    }
                }
            })
            .collect()
    };

    let mut loaded_rules: Vec<RuleSpec> = Vec::new();
    let mut seen_ids = BTreeSet::new();
    for rp in &rule_paths {
        match load_rules(rp, true) {
            Ok(rules) => {
                for rule in rules {
                    if !seen_ids.insert(rule.id.clone()) {
                        eprintln!("rule error: Duplicate rule id '{}' found.", rule.id);
                        return 2;
                    }
                    loaded_rules.push(rule);
                }
            }
            Err(exc) => {
                eprintln!("rule error: {exc}");
                return 2;
            }
        }
    }

    let db_path = match &args.db {
        Some(db) => db.clone(),
        None => root
            .join(".pyward")
            .join("cache.sqlite")
            .to_string_lossy()
            .into_owned(),
    };
    let source_roots_slice: Option<&[PathBuf]> = if args.source_roots.is_empty() {
        None
    } else {
        Some(&args.source_roots)
    };

    let mut store = match FactStore::open(&db_path) {
        Ok(store) => store,
        Err(exc) => {
            eprintln!("error: {exc}");
            return 2;
        }
    };

    let required_slices = required_workspace_slices(&loaded_rules);
    let stats = match store.index_with_options(
        &root,
        source_roots_slice,
        IndexOptions::in_memory(args.rebuild)
            .with_excludes(args.excludes.clone())
            .with_slices(required_slices),
    ) {
        Ok(stats) => stats,
        Err(exc) => {
            eprintln!("error: {exc}");
            return 2;
        }
    };
    for err in &stats.parse_errors {
        eprintln!("warning: {err}");
    }
    if args.source_roots.is_empty()
        && let Some(ws) = store.workspace()
        && let Some(hint) = suggest_source_root_hint(&root, ws)
    {
        eprintln!("hint: {hint}");
    }

    let mut diagnostics = match evaluate_rules(&mut store, &root, &loaded_rules) {
        Ok(diags) => diags,
        Err(PywardError::Sqlite(exc)) => {
            eprintln!("sql error: {exc}");
            return 2;
        }
        Err(exc) => {
            eprintln!("error: {exc}");
            return 2;
        }
    };

    if let Some(ref base_ref) = args.diff {
        diagnostics = match filter_diff_diagnostics_with_excludes(
            &root,
            base_ref,
            &loaded_rules,
            diagnostics,
            source_roots_slice,
            &args.excludes,
        ) {
            Ok(diags) => diags,
            Err(exc) => {
                eprintln!("diff error: {exc}");
                return 2;
            }
        };
    }

    match args.format {
        OutputFormat::Json => println!("{}", format_json(&diagnostics, args.diff.as_deref())),
        OutputFormat::Sarif => println!("{}", format_sarif(&diagnostics)),
        OutputFormat::Text => println!("{}", format_text(&diagnostics)),
    }

    let threshold = args.fail_on.rank();
    let has_failing = diagnostics
        .iter()
        .any(|d| severity_rank(&d.severity) >= threshold);
    i32::from(has_failing)
}

fn discover_pyward_rule_dirs(root: &Path) -> Vec<PathBuf> {
    const SKIP_DIRS: &[&str] = &[
        ".git",
        ".hg",
        ".svn",
        ".venv",
        "venv",
        "env",
        "__pycache__",
        ".pytest_cache",
        ".ruff_cache",
        ".mypy_cache",
        ".tox",
        "build",
        "dist",
        "node_modules",
        "target",
    ];

    fn walk(dir: &Path, seen_dirs: &mut BTreeSet<PathBuf>, found: &mut Vec<PathBuf>) {
        let Ok(canon) = fs::canonicalize(dir) else {
            return;
        };
        if !seen_dirs.insert(canon) {
            return;
        }
        let candidate = dir.join(".pyward").join("rules");
        if candidate.is_dir() {
            found.push(candidate);
        }
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        let mut subdirs = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name == ".pyward" || SKIP_DIRS.contains(&name.as_str()) {
                continue;
            }
            let path = entry.path();
            let is_dir = entry
                .file_type()
                .is_ok_and(|ft| ft.is_dir() || (ft.is_symlink() && path.is_dir()));
            if is_dir {
                subdirs.push(path);
            }
        }
        subdirs.sort();
        for sub in subdirs {
            walk(&sub, seen_dirs, found);
        }
    }

    let mut seen_dirs = BTreeSet::new();
    let mut found = Vec::new();
    walk(root, &mut seen_dirs, &mut found);
    found.sort();
    found
}

fn run_test_rules(args: &TestRulesArgs) -> i32 {
    let rules = if let Some(ref rp) = args.rules_path {
        match load_rules(rp, true) {
            Ok(rules) => rules,
            Err(exc) => {
                eprintln!("rule error: {exc}");
                return 2;
            }
        }
    } else {
        let default_dir = PathBuf::from(".pyward/rules");
        let rule_dirs = if default_dir.exists() {
            vec![default_dir]
        } else {
            discover_pyward_rule_dirs(Path::new("."))
        };
        if rule_dirs.is_empty() {
            eprintln!(
                "error: No rule directory found at '.pyward/rules'. Pass a rule file or directory explicitly (e.g. 'pyward test-rules examples/rules')."
            );
            return 2;
        }
        let mut combined = Vec::new();
        let mut seen_ids = BTreeSet::new();
        for dir in &rule_dirs {
            match load_rules(dir, true) {
                Ok(loaded) => {
                    for rule in loaded {
                        if !seen_ids.insert(rule.id.clone()) {
                            eprintln!("rule error: Duplicate rule id '{}' found.", rule.id);
                            return 2;
                        }
                        combined.push(rule);
                    }
                }
                Err(exc) => {
                    eprintln!("rule error: {exc}");
                    return 2;
                }
            }
        }
        combined
    };

    let report = match run_rule_tests(&rules) {
        Ok(report) => report,
        Err(PywardError::Sqlite(exc)) => {
            eprintln!("sql error: {exc}");
            return 2;
        }
        Err(exc) => {
            eprintln!("error: {exc}");
            return 2;
        }
    };

    if args.as_json {
        match serde_json::to_string_pretty(&report) {
            Ok(text) => println!("{text}"),
            Err(exc) => {
                eprintln!("error: {exc}");
                return 2;
            }
        }
        return i32::from(report.failed > 0);
    }

    for res in &report.results {
        let badge = if res.passed { "PASS" } else { "FAIL" };
        if res.detail.is_empty() {
            println!(
                "[{badge}] {} ({}: {})",
                res.rule_id, res.case_kind, res.case_name
            );
        } else {
            println!(
                "[{badge}] {} ({}: {}) -- {}",
                res.rule_id, res.case_kind, res.case_name, res.detail
            );
        }
    }
    println!(
        "\n{}/{} fixture(s) passed across {} rule(s).",
        report.passed,
        report.total,
        rules.len()
    );
    i32::from(report.failed > 0)
}

fn run_presets(args: &PresetsArgs) -> i32 {
    let tier2_msg = "Use `query:` (read-only SQLite SQL over the 10 fact tables) when Tier 1 presets cannot express a custom multi-table join.";
    let presets = preset_capabilities_json();
    let boundaries = capability_boundaries_json();

    if args.as_json {
        let payload = json!({
            "presets": presets,
            "tier2_escape_hatch": tier2_msg,
            "boundaries": boundaries,
        });
        match serde_json::to_string_pretty(&payload) {
            Ok(text) => println!("{text}"),
            Err(exc) => {
                eprintln!("error: {exc}");
                return 2;
            }
        }
        return 0;
    }

    println!("pyward Tier 1 Rule Kinds (`kind:` / `preset:`):\n");
    if let Some(map) = presets.as_object() {
        let keys = [
            "forbid_import_path",
            "restrict_import",
            "forbid_usage",
            "call_contract",
            "require_contract",
            "dead_symbols",
        ];
        for name in keys {
            if let Some(info) = map.get(name).and_then(Value::as_object) {
                let summary = info.get("summary").and_then(Value::as_str).unwrap_or("");
                println!("  * {name}: {summary}");
                for field_key in ["required", "optional", "where_keys", "clause_keys"] {
                    if let Some(arr) = info.get(field_key).and_then(Value::as_array)
                        && !arr.is_empty()
                    {
                        let label = field_key.replace('_', " ");
                        let items: Vec<&str> = arr.iter().filter_map(Value::as_str).collect();
                        println!("      {label}: {}", items.join(", "));
                    }
                }
            }
        }
    }
    println!("\n  (Legacy alias: `forbid_call` -> `forbid_usage` with `kinds: [call]`)");
    println!("\nTier 2 Escape Hatch:\n  * {tier2_msg}");
    println!("\nWhat pyward CAN Check:");
    if let Some(can) = boundaries.get("can_check").and_then(Value::as_array) {
        for item in can.iter().filter_map(Value::as_str) {
            println!("  + {item}");
        }
    }
    println!("\nWhat pyward CANNOT Check (By Design):");
    if let Some(cannot) = boundaries.get("cannot_check").and_then(Value::as_array) {
        for item in cannot.iter().filter_map(Value::as_str) {
            println!("  - {item}");
        }
    }
    0
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let code = match &cli.command {
        None => {
            let _ = Cli::command().print_help();
            println!();
            0
        }
        Some(Commands::Check(args)) => run_check(args),
        Some(Commands::TestRules(args)) => run_test_rules(args),
        Some(Commands::Presets(args)) => run_presets(args),
        Some(Commands::Facts(args)) => run_facts(args),
    };
    ExitCode::from(u8::try_from(code).unwrap_or(2))
}
