use std::collections::BTreeMap;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::Command;

use tar::Archive;
use tempfile::TempDir;

use crate::diagnostics::Diagnostic;
use crate::engine::evaluate_rules;
use crate::error::PywardError;
use crate::rules::RuleSpec;
use crate::store::{FactStore, IndexOptions};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Fingerprint {
    ImportPath {
        rule_id: String,
        file: String,
        witness_to_modules: Vec<String>,
    },
    General {
        rule_id: String,
        file: String,
        symbol: Option<String>,
        hops: Vec<(String, String, Option<String>)>,
    },
}

fn diagnostic_fingerprint(diag: &Diagnostic) -> Fingerprint {
    if !diag.witness_path.is_empty() && diag.witness_path.iter().all(|h| h.kind == "import") {
        Fingerprint::ImportPath {
            rule_id: diag.rule_id.clone(),
            file: diag.primary_location.file.clone(),
            witness_to_modules: diag
                .witness_path
                .iter()
                .map(|h| h.to_module.clone())
                .collect(),
        }
    } else {
        Fingerprint::General {
            rule_id: diag.rule_id.clone(),
            file: diag.primary_location.file.clone(),
            symbol: diag.primary_location.symbol.clone(),
            hops: diag
                .witness_path
                .iter()
                .map(|h| (h.kind.clone(), h.to_module.clone(), h.snippet.clone()))
                .collect(),
        }
    }
}

/// Return only diagnostics newly introduced relative to `base_ref`.
pub fn filter_diff_diagnostics(
    root: &Path,
    base_ref: &str,
    rules: &[RuleSpec],
    current_diags: Vec<Diagnostic>,
    source_roots: Option<&[PathBuf]>,
) -> Result<Vec<Diagnostic>, PywardError> {
    filter_diff_diagnostics_with_excludes(root, base_ref, rules, current_diags, source_roots, &[])
}

/// Return only diagnostics newly introduced relative to `base_ref`, applying `excludes`.
pub fn filter_diff_diagnostics_with_excludes(
    root: &Path,
    base_ref: &str,
    rules: &[RuleSpec],
    current_diags: Vec<Diagnostic>,
    source_roots: Option<&[PathBuf]>,
    excludes: &[String],
) -> Result<Vec<Diagnostic>, PywardError> {
    let verify = Command::new("git")
        .arg("-C")
        .arg(root)
        .arg("rev-parse")
        .arg("--verify")
        .arg(base_ref)
        .output()
        .map_err(|exc| PywardError::Diff(format!("Failed to run git: {exc}")))?;

    if !verify.status.success() {
        let stderr = String::from_utf8_lossy(&verify.stderr).trim().to_owned();
        let msg = if stderr.is_empty() {
            format!("invalid git ref '{base_ref}'")
        } else {
            stderr
        };
        return Err(PywardError::Diff(format!(
            "Unable to resolve git base ref '{base_ref}': {msg}"
        )));
    }

    let tmp_dir = TempDir::with_prefix("pyward-diff-")?;
    let tmp_root = tmp_dir.path();
    let tar_path = tmp_root.join("base.tar");
    let snapshot_dir = tmp_root.join("snapshot");
    fs::create_dir_all(&snapshot_dir)?;

    let archive = Command::new("git")
        .arg("-C")
        .arg(root)
        .arg("archive")
        .arg("--format=tar")
        .arg(format!("--output={}", tar_path.display()))
        .arg(base_ref)
        .output()
        .map_err(|exc| PywardError::Diff(format!("Failed to run git archive: {exc}")))?;

    if !archive.status.success() {
        let stderr = String::from_utf8_lossy(&archive.stderr).trim().to_owned();
        let msg = if stderr.is_empty() {
            "git archive failed".to_owned()
        } else {
            stderr
        };
        return Err(PywardError::Diff(format!(
            "Failed to export snapshot for '{base_ref}': {msg}"
        )));
    }

    let tar_file = File::open(&tar_path)?;
    let mut ar = Archive::new(tar_file);
    ar.unpack(&snapshot_dir)?;

    let resolved_root = fs::canonicalize(root)?;
    let base_source_roots: Option<Vec<PathBuf>> = source_roots.map(|srs| {
        srs.iter()
            .map(|sr| {
                let abs = if sr.is_absolute() {
                    fs::canonicalize(sr).unwrap_or_else(|_| sr.clone())
                } else {
                    fs::canonicalize(resolved_root.join(sr)).unwrap_or_else(|_| sr.clone())
                };
                match abs.strip_prefix(&resolved_root) {
                    Ok(rel) => snapshot_dir.join(rel),
                    Err(_) => snapshot_dir.join(sr),
                }
            })
            .collect()
    });

    let mut base_store = FactStore::open(":memory:")?;
    base_store.index_with_options(
        &snapshot_dir,
        base_source_roots.as_deref(),
        IndexOptions::in_memory(false).with_excludes(excludes.to_vec()),
    )?;
    let base_diags = evaluate_rules(&mut base_store, &snapshot_dir, rules)?;

    let mut base_counts: BTreeMap<Fingerprint, usize> = BTreeMap::new();
    for d in &base_diags {
        *base_counts.entry(diagnostic_fingerprint(d)).or_insert(0) += 1;
    }

    let mut newly_introduced = Vec::new();
    for diag in current_diags {
        let fp = diagnostic_fingerprint(&diag);
        if let Some(count) = base_counts.get_mut(&fp)
            && *count > 0
        {
            *count -= 1;
            continue;
        }
        newly_introduced.push(diag);
    }

    Ok(newly_introduced)
}
