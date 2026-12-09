use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::json;

/// Primary or secondary source code location for a diagnostic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Location {
    pub file: String,
    pub line: usize,
    pub col: usize,
    pub symbol: Option<String>,
}

/// One ordered hop in a multi-step witness path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WitnessHop {
    pub hop: usize,
    pub kind: String,
    pub from_module: String,
    pub to_module: String,
    pub file: String,
    pub line: usize,
    pub col: usize,
    pub snippet: Option<String>,
}

/// Note explaining dynamic language features that lowered static certainty.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UncertaintyNote {
    pub kind: String,
    pub file: String,
    pub line: usize,
    pub col: usize,
    pub detail: String,
}

/// Rule violation diagnostic produced by `pyward`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diagnostic {
    pub rule_id: String,
    pub severity: String,
    pub confidence: String,
    pub message: String,
    pub primary_location: Location,
    #[serde(default)]
    pub witness_path: Vec<WitnessHop>,
    #[serde(default)]
    pub uncertainty: Vec<UncertaintyNote>,
    #[serde(default)]
    pub suggested_fix: Option<String>,
}

/// Format diagnostics into a concise human-readable text report.
pub fn format_text(diagnostics: &[Diagnostic]) -> String {
    if diagnostics.is_empty() {
        return "pyward: 0 violations found.".to_owned();
    }

    let mut blocks = Vec::with_capacity(diagnostics.len());
    for diag in diagnostics {
        let loc = &diag.primary_location;
        let sym_suffix = loc
            .symbol
            .as_deref()
            .map_or_else(String::new, |s| format!(" ({s})"));
        let mut lines = vec![
            format!(
                "{}[{}] (confidence={}): {}",
                diag.severity, diag.rule_id, diag.confidence, diag.message
            ),
            format!("  --> {}:{}:{}{sym_suffix}", loc.file, loc.line, loc.col),
        ];
        if !diag.witness_path.is_empty() {
            lines.push("  witness path:".to_owned());
            for hop in &diag.witness_path {
                let snippet = hop
                    .snippet
                    .as_deref()
                    .map_or_else(String::new, |s| format!(" | {s}"));
                lines.push(format!(
                    "    {}. [{}] {} -> {} ({}:{}:{}){snippet}",
                    hop.hop, hop.kind, hop.from_module, hop.to_module, hop.file, hop.line, hop.col
                ));
            }
        }
        if !diag.uncertainty.is_empty() {
            lines.push("  uncertainty:".to_owned());
            for note in &diag.uncertainty {
                lines.push(format!(
                    "    - [{}] {} ({}:{}:{})",
                    note.kind, note.detail, note.file, note.line, note.col
                ));
            }
        }
        if let Some(ref fix) = diag.suggested_fix {
            lines.push(format!("  help: {fix}"));
        }
        blocks.push(lines.join("\n"));
    }

    format!(
        "{}\n\nFound {} violation(s).",
        blocks.join("\n\n"),
        diagnostics.len()
    )
}

/// Format diagnostics using pyward's structured JSON schema (v1.0).
pub fn format_json(diagnostics: &[Diagnostic], diff_base: Option<&str>) -> String {
    let payload = json!({
        "schema_version": "1.0",
        "tool": "pyward",
        "tool_version": env!("CARGO_PKG_VERSION"),
        "diff_base": diff_base,
        "diagnostics": diagnostics,
    });
    serde_json::to_string_pretty(&payload).unwrap_or_else(|_| "{}".to_owned())
}

fn sarif_level(severity: &str) -> &'static str {
    match severity {
        "error" => "error",
        "warning" => "warning",
        _ => "note",
    }
}

/// Format diagnostics as a SARIF 2.1.0 JSON report.
pub fn format_sarif(diagnostics: &[Diagnostic]) -> String {
    let mut rules_seen: BTreeMap<String, serde_json::Value> = BTreeMap::new();
    let mut rule_order: Vec<String> = Vec::new();
    let mut results = Vec::with_capacity(diagnostics.len());

    for diag in diagnostics {
        if !rules_seen.contains_key(&diag.rule_id) {
            rule_order.push(diag.rule_id.clone());
            rules_seen.insert(
                diag.rule_id.clone(),
                json!({
                    "id": diag.rule_id,
                    "shortDescription": { "text": diag.message },
                }),
            );
        }

        let loc = &diag.primary_location;
        let mut result_obj = json!({
            "ruleId": diag.rule_id,
            "level": sarif_level(&diag.severity),
            "message": { "text": diag.message },
            "locations": [
                {
                    "physicalLocation": {
                        "artifactLocation": { "uri": loc.file },
                        "region": { "startLine": loc.line, "startColumn": loc.col },
                    }
                }
            ],
            "properties": {
                "confidence": diag.confidence,
                "symbol": loc.symbol,
                "suggested_fix": diag.suggested_fix,
            },
        });

        if !diag.witness_path.is_empty()
            && let Some(map) = result_obj.as_object_mut()
        {
            let flow_locs: Vec<serde_json::Value> = diag
                .witness_path
                .iter()
                .map(|hop| {
                    json!({
                        "location": {
                            "physicalLocation": {
                                "artifactLocation": { "uri": hop.file },
                                "region": { "startLine": hop.line, "startColumn": hop.col },
                            },
                            "message": {
                                "text": format!("[{}] {} -> {}", hop.kind, hop.from_module, hop.to_module)
                            },
                        }
                    })
                })
                .collect();
            map.insert(
                "codeFlows".to_owned(),
                json!([
                    {
                        "threadFlows": [
                            { "locations": flow_locs }
                        ]
                    }
                ]),
            );
        }
        results.push(result_obj);
    }

    let rules_arr: Vec<serde_json::Value> = rule_order
        .into_iter()
        .filter_map(|id| rules_seen.remove(&id))
        .collect();

    let sarif = json!({
        "$schema": "https://json.schemastore.org/sarif-2.1.0.json",
        "version": "2.1.0",
        "runs": [
            {
                "tool": {
                    "driver": {
                        "name": "pyward",
                        "version": env!("CARGO_PKG_VERSION"),
                        "rules": rules_arr,
                    }
                },
                "results": results,
            }
        ],
    });
    serde_json::to_string_pretty(&sarif).unwrap_or_else(|_| "{}".to_owned())
}
