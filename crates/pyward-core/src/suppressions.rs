use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;

use crate::diagnostics::Diagnostic;
use crate::rules::RuleSpec;

static IGNORE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"#\s*pyward:\s*ignore\[([^\]]+)\](?:\s*--\s*(.+))?$")
        .expect("invariant: suppression regex is valid")
});

fn parse_ignore_comment(line_text: &str) -> Option<(BTreeSet<String>, String)> {
    let caps = IGNORE_RE.captures(line_text)?;
    let ids_raw = caps.get(1)?.as_str();
    let rule_ids: BTreeSet<String> = ids_raw
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect();
    if rule_ids.is_empty() {
        return None;
    }
    let reason = caps
        .get(2)
        .map_or_else(String::new, |m| m.as_str().trim().to_owned());
    Some((rule_ids, reason))
}

fn find_suppression(
    root: &Path,
    lines_cache: &mut BTreeMap<String, Vec<String>>,
    rel_path: &str,
    line_no: usize,
    rule_id: &str,
) -> Option<String> {
    if !lines_cache.contains_key(rel_path) {
        let loaded = fs::read_to_string(root.join(rel_path))
            .map_or_default(|text| text.lines().map(ToOwned::to_owned).collect());
        lines_cache.insert(rel_path.to_owned(), loaded);
    }
    let lines = lines_cache.get(rel_path)?;

    if line_no >= 1
        && line_no <= lines.len()
        && let Some((ids, reason)) = parse_ignore_comment(&lines[line_no - 1])
        && ids.contains(rule_id)
    {
        return Some(reason);
    }
    if line_no >= 2 && line_no <= lines.len() {
        let prev = &lines[line_no - 2];
        if prev.trim_start().starts_with('#')
            && let Some((ids, reason)) = parse_ignore_comment(prev)
            && ids.contains(rule_id)
        {
            return Some(reason);
        }
    }
    None
}

/// Filter or annotate diagnostics according to per-rule inline-ignore policy.
pub fn apply_suppressions(
    root: &Path,
    rules: &[RuleSpec],
    diagnostics: Vec<Diagnostic>,
) -> Vec<Diagnostic> {
    if diagnostics.is_empty() {
        return Vec::new();
    }

    let rules_by_id: BTreeMap<&str, &RuleSpec> = rules.iter().map(|r| (r.id.as_str(), r)).collect();
    let mut lines_cache: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut kept = Vec::new();

    for mut diag in diagnostics {
        let Some(reason) = find_suppression(
            root,
            &mut lines_cache,
            &diag.primary_location.file,
            diag.primary_location.line,
            &diag.rule_id,
        ) else {
            kept.push(diag);
            continue;
        };

        let Some(&rule) = rules_by_id.get(diag.rule_id.as_str()) else {
            let note = format!(
                "Inline suppression is disabled for rule '{}'.",
                diag.rule_id
            );
            diag.suggested_fix = Some(match diag.suggested_fix {
                Some(prev) => format!("{prev} ({note})"),
                None => note,
            });
            kept.push(diag);
            continue;
        };

        if !rule.allow_inline_ignore {
            let note = format!(
                "Inline suppression is disabled for rule '{}'.",
                diag.rule_id
            );
            diag.suggested_fix = Some(match diag.suggested_fix {
                Some(prev) => format!("{prev} ({note})"),
                None => note,
            });
            kept.push(diag);
            continue;
        }

        if rule.require_ignore_reason && reason.is_empty() {
            let note = format!(
                "Inline suppression for '{}' requires a reason (`# pyward: ignore[...] -- <reason>`).",
                diag.rule_id
            );
            diag.suggested_fix = Some(match diag.suggested_fix {
                Some(prev) => format!("{prev} ({note})"),
                None => note,
            });
            kept.push(diag);
        }
    }

    kept
}
