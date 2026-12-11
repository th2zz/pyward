use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};
use tempfile::TempDir;

use crate::diagnostics::Diagnostic;
use crate::engine::evaluate_rule;
use crate::error::PywardError;
use crate::rules::{RuleSpec, RuleTestExpect};
use crate::store::{FactStore, IndexOptions};

/// Result of executing one pass or fail rule fixture.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FixtureResult {
    pub rule_id: String,
    pub case_name: String,
    pub case_kind: String,
    pub passed: bool,
    pub detail: String,
}

/// Summary report across all rule fixtures executed by `run_rule_tests`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleTestReport {
    pub total: usize,
    pub passed: usize,
    pub failed: usize,
    pub results: Vec<FixtureResult>,
}

fn write_fixture_files(
    root: &Path,
    files: &std::collections::BTreeMap<String, String>,
) -> Result<(), PywardError> {
    for (rel_path, content) in files {
        let target = root.join(rel_path);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&target, content)?;
    }
    Ok(())
}

fn matches_expect(diag: &Diagnostic, exp: &RuleTestExpect) -> bool {
    if let Some(ref exp_rule) = exp.rule
        && &diag.rule_id != exp_rule
    {
        return false;
    }
    if let Some(ref exp_file) = exp.file
        && &diag.primary_location.file != exp_file
    {
        return false;
    }
    if let Some(exp_line) = exp.line
        && diag.primary_location.line != exp_line
    {
        return false;
    }
    if let Some(ref exp_conf) = exp.confidence
        && &diag.confidence != exp_conf
    {
        return false;
    }
    if let Some(ref exp_sym) = exp.symbol {
        let sym = diag.primary_location.symbol.as_deref().unwrap_or("");
        if sym != exp_sym && !sym.ends_with(&format!(":{exp_sym}")) {
            return false;
        }
    }
    if let Some(ref exp_witness) = exp.witness_modules {
        if diag.witness_path.is_empty() {
            return false;
        }
        let mut actual_mods = Vec::with_capacity(diag.witness_path.len() + 1);
        actual_mods.push(diag.witness_path[0].from_module.clone());
        for hop in &diag.witness_path {
            actual_mods.push(hop.to_module.clone());
        }
        if &actual_mods != exp_witness {
            return false;
        }
    }
    true
}

/// Execute inline and companion `tests.pass` and `tests.fail` fixtures for every rule.
pub fn run_rule_tests(rules: &[RuleSpec]) -> Result<RuleTestReport, PywardError> {
    let mut results = Vec::new();

    for rule in rules {
        for case in &rule.tests.pass_cases {
            let tmp_dir = TempDir::with_prefix("pyward-test-")?;
            let tmp_root = tmp_dir.path();
            write_fixture_files(tmp_root, &case.files)?;

            let mut store = FactStore::open(":memory:")?;
            let stats = store.index_with_options(tmp_root, None, IndexOptions::in_memory(false))?;
            if !stats.parse_errors.is_empty() {
                results.push(FixtureResult {
                    rule_id: rule.id.clone(),
                    case_name: case.name.clone(),
                    case_kind: "pass".to_owned(),
                    passed: false,
                    detail: format!("Parse errors in fixture: {:?}", stats.parse_errors),
                });
                continue;
            }
            let diags = evaluate_rule(&mut store, tmp_root, rule)?;
            if diags.is_empty() {
                results.push(FixtureResult {
                    rule_id: rule.id.clone(),
                    case_name: case.name.clone(),
                    case_kind: "pass".to_owned(),
                    passed: true,
                    detail: String::new(),
                });
            } else {
                let formatted: Vec<String> = diags
                    .iter()
                    .map(|d| {
                        format!(
                            "{}:{} {}",
                            d.primary_location.file, d.primary_location.line, d.message
                        )
                    })
                    .collect();
                results.push(FixtureResult {
                    rule_id: rule.id.clone(),
                    case_name: case.name.clone(),
                    case_kind: "pass".to_owned(),
                    passed: false,
                    detail: format!(
                        "Expected 0 violations, got {}: {}",
                        diags.len(),
                        formatted.join("; ")
                    ),
                });
            }
        }

        for case in &rule.tests.fail_cases {
            let tmp_dir = TempDir::with_prefix("pyward-test-")?;
            let tmp_root = tmp_dir.path();
            write_fixture_files(tmp_root, &case.files)?;

            let mut store = FactStore::open(":memory:")?;
            let stats = store.index_with_options(tmp_root, None, IndexOptions::in_memory(false))?;
            if !stats.parse_errors.is_empty() {
                results.push(FixtureResult {
                    rule_id: rule.id.clone(),
                    case_name: case.name.clone(),
                    case_kind: "fail".to_owned(),
                    passed: false,
                    detail: format!("Parse errors in fixture: {:?}", stats.parse_errors),
                });
                continue;
            }
            let diags = evaluate_rule(&mut store, tmp_root, rule)?;
            if diags.is_empty() {
                results.push(FixtureResult {
                    rule_id: rule.id.clone(),
                    case_name: case.name.clone(),
                    case_kind: "fail".to_owned(),
                    passed: false,
                    detail: "Expected violation(s), got 0.".to_owned(),
                });
                continue;
            }

            let unmatched: Vec<&RuleTestExpect> = case
                .expect
                .iter()
                .filter(|exp| !diags.iter().any(|d| matches_expect(d, exp)))
                .collect();

            if unmatched.is_empty() {
                results.push(FixtureResult {
                    rule_id: rule.id.clone(),
                    case_name: case.name.clone(),
                    case_kind: "fail".to_owned(),
                    passed: true,
                    detail: String::new(),
                });
            } else {
                let actual_summary: Vec<String> = diags
                    .iter()
                    .map(|d| {
                        let w_mods: Vec<&str> = if d.witness_path.is_empty() {
                            Vec::new()
                        } else {
                            let mut v = vec![d.witness_path[0].from_module.as_str()];
                            v.extend(d.witness_path.iter().map(|h| h.to_module.as_str()));
                            v
                        };
                        format!(
                            "{}@{}:{} sym={:?} conf={} witness={:?}",
                            d.rule_id,
                            d.primary_location.file,
                            d.primary_location.line,
                            d.primary_location.symbol,
                            d.confidence,
                            w_mods
                        )
                    })
                    .collect();
                results.push(FixtureResult {
                    rule_id: rule.id.clone(),
                    case_name: case.name.clone(),
                    case_kind: "fail".to_owned(),
                    passed: false,
                    detail: format!(
                        "Expectation mismatch: {unmatched:?}; actual: {actual_summary:?}"
                    ),
                });
            }
        }
    }

    let passed = results.iter().filter(|r| r.passed).count();
    let total = results.len();
    Ok(RuleTestReport {
        total,
        passed,
        failed: total - passed,
        results,
    })
}
