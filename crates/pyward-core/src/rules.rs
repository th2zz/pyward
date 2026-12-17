use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Value as JsonValue, json};
use serde_yaml::{Mapping, Value as YamlValue};

use crate::error::PywardError;

const VALID_SEVERITIES: [&str; 3] = ["error", "warning", "info"];
const VALID_CONFIDENCES: [&str; 3] = ["high", "medium", "low"];
const VALID_USAGE_KINDS: [&str; 4] = ["call", "attribute", "load", "inherits"];
const VALID_RESTRICT_MODES: [&str; 2] = ["direct", "transitive"];
const VALID_ARG_KINDS: [&str; 5] = ["fstring", "str_concat", "str_format", "literal", "starred"];

const TOP_LEVEL_META_KEYS: [&str; 12] = [
    "id",
    "severity",
    "message",
    "description",
    "kind",
    "preset",
    "config",
    "query",
    "suggest",
    "allow_inline_ignore",
    "require_ignore_reason",
    "tests",
];

const CONTRACT_WHERE_KEYS: [&str; 6] = [
    "in_modules",
    "exclude_modules",
    "symbol_kind",
    "decorated_with",
    "inherits_from",
    "name_matches",
];

const CONTRACT_CLAUSE_KEYS: [&str; 10] = [
    "calls",
    "imports",
    "has_parameter_annotation",
    "has_parameter_default_call",
    "has_decorator",
    "has_decorator_kwarg",
    "decorator_kwarg_values",
    "require_typed_params",
    "require_return_annotation",
    "max_lines",
];

const DEAD_ENTRYPOINT_KEYS: [&str; 3] = ["modules", "symbols", "decorators"];

/// Expected diagnostic match inside a rule's `tests.fail` case.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleTestExpect {
    pub rule: Option<String>,
    pub file: Option<String>,
    pub symbol: Option<String>,
    pub line: Option<usize>,
    pub confidence: Option<String>,
    pub witness_modules: Option<Vec<String>>,
}

/// Single pass or fail fixture case embedded in a rule definition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleTestCase {
    pub name: String,
    pub files: BTreeMap<String, String>,
    pub expect: Vec<RuleTestExpect>,
}

/// Inline and companion fixture tests attached to a rule.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleTests {
    pub pass_cases: Vec<RuleTestCase>,
    pub fail_cases: Vec<RuleTestCase>,
}

/// Normalized configuration for `forbid_import_path`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForbidImportPathConfig {
    pub from_modules: Vec<String>,
    pub to_modules: Vec<String>,
    pub exclude_through: Vec<String>,
    pub ignore_type_checking: bool,
    pub ignore_lazy: bool,
}

/// Normalized configuration for `restrict_import`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestrictImportConfig {
    pub targets: Vec<String>,
    pub allow_in: Vec<String>,
    pub allow_symbols: Vec<String>,
    pub mode: String,
    pub ignore_type_checking: bool,
    pub ignore_lazy: bool,
}

/// Normalized configuration for `forbid_usage` / `forbid_call`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForbidUsageConfig {
    pub target_symbols: Vec<String>,
    pub allow_in_modules: Vec<String>,
    pub forbid_in_modules: Vec<String>,
    pub kinds: Vec<String>,
}

/// Normalized configuration for `call_contract`.
#[derive(Debug, Clone, PartialEq)]
pub struct CallContractConfig {
    pub target_symbols: Vec<String>,
    pub allow_in_modules: Vec<String>,
    pub forbid_in_modules: Vec<String>,
    pub require_kwargs: Vec<String>,
    pub forbid_kwargs: Vec<String>,
    pub require_kwarg_values: BTreeMap<String, JsonValue>,
    pub forbid_kwarg_values: BTreeMap<String, JsonValue>,
    pub min_args: Option<usize>,
    pub max_args: Option<usize>,
    pub forbid_arg_kinds: Vec<String>,
    pub forbid_arg_regex: BTreeMap<String, String>,
    pub forbid_in_async: bool,
    pub forbid_in_loop: bool,
}

/// Typed `require_contract` clause condition.
#[derive(Debug, Clone, PartialEq)]
pub enum ContractClauseValue {
    Patterns(Vec<String>),
    ScalarMap(BTreeMap<String, JsonValue>),
    Bool(bool),
    PositiveInt(usize),
}

/// Normalized configuration for `require_contract`.
#[derive(Debug, Clone, PartialEq)]
pub struct RequireContractConfig {
    pub where_filter: BTreeMap<String, Vec<String>>,
    pub require_any: BTreeMap<String, ContractClauseValue>,
    pub require_all: BTreeMap<String, ContractClauseValue>,
    pub forbid: BTreeMap<String, ContractClauseValue>,
    pub ignore_type_checking: bool,
    pub ignore_lazy: bool,
}

/// Normalized configuration for `dead_symbols`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeadSymbolsConfig {
    pub in_modules: Vec<String>,
    pub exclude_modules: Vec<String>,
    pub entrypoints: BTreeMap<String, Vec<String>>,
    pub entrypoint_packs: Vec<String>,
    pub include_kinds: Vec<String>,
    pub ignore_dunder: bool,
    pub ignore_public_all_exports: bool,
    pub ignore_nested_functions: bool,
    pub downgrade_on_dynamic_escapes: bool,
    pub min_confidence: String,
}

/// Strongly-typed preset configuration enum.
#[derive(Debug, Clone, PartialEq)]
pub enum PresetConfig {
    ForbidImportPath(ForbidImportPathConfig),
    RestrictImport(RestrictImportConfig),
    ForbidUsage(ForbidUsageConfig),
    CallContract(CallContractConfig),
    RequireContract(RequireContractConfig),
    DeadSymbols(DeadSymbolsConfig),
}

/// Validated rule specification (Tier 1 preset or Tier 2 SQL query).
#[derive(Debug, Clone, PartialEq)]
pub struct RuleSpec {
    pub id: String,
    pub severity: String,
    pub message: String,
    pub preset: Option<String>,
    pub config: Option<PresetConfig>,
    pub query: Option<String>,
    pub suggest: Option<String>,
    pub description: Option<String>,
    pub allow_inline_ignore: bool,
    pub require_ignore_reason: bool,
    pub tests: RuleTests,
    pub source_path: Option<String>,
}

/// Return machine-readable Tier 1 preset capability metadata for `pyward presets`.
pub fn preset_capabilities_json() -> JsonValue {
    json!({
        "forbid_import_path": {
            "summary": "Forbid direct or transitive module import paths and report witness hops.",
            "required": ["from (or from_modules)", "to (or to_modules)"],
            "optional": ["exclude_through", "ignore_type_checking", "ignore_lazy", "suggest"],
        },
        "restrict_import": {
            "summary": "Restrict imports of internal or third-party libraries to allowed modules, with optional symbol exemptions.",
            "required": ["targets", "allow_in"],
            "optional": [
                "allow_symbols",
                "mode (direct | transitive)",
                "ignore_type_checking",
                "ignore_lazy",
                "suggest",
            ],
        },
        "forbid_usage": {
            "summary": "Forbid calls, attributes, loads, and class inheritance of resolved symbols (generalizes `forbid_call` across aliases and __init__.py re-exports).",
            "required": ["targets (or target_symbols)"],
            "optional": [
                "allow_in (or allow_in_modules)",
                "forbid_in (or forbid_in_modules)",
                "kinds (call, attribute, load, inherits)",
                "suggest",
            ],
        },
        "call_contract": {
            "summary": "Enforce argument, keyword, async, and loop constraints at resolved call sites.",
            "required": ["targets", "at least one call constraint"],
            "optional": [
                "allow_in",
                "forbid_in",
                "require_kwargs",
                "forbid_kwargs",
                "require_kwarg_values",
                "forbid_kwarg_values",
                "min_args",
                "max_args",
                "forbid_arg_kinds",
                "forbid_arg_regex",
                "forbid_in_async",
                "forbid_in_loop",
                "suggest",
            ],
        },
        "require_contract": {
            "summary": "Enforce semantic contracts on symbols selected by `where`.",
            "required": ["where", "one of: require_any | require_all | forbid"],
            "optional": ["ignore_type_checking", "ignore_lazy", "suggest"],
            "where_keys": CONTRACT_WHERE_KEYS,
            "clause_keys": CONTRACT_CLAUSE_KEYS,
        },
        "dead_symbols": {
            "summary": "Find symbols unreachable from entry points with dynamic-escape confidence.",
            "required": [],
            "optional": [
                "in_modules",
                "exclude_modules",
                "entrypoints",
                "entrypoint_packs",
                "include_kinds",
                "ignore_dunder",
                "ignore_public_all_exports",
                "ignore_nested_functions",
                "downgrade_on_dynamic_escapes",
                "min_confidence",
                "suggest",
            ],
        },
    })
}

/// Return capability boundary bullets for `pyward presets`.
pub fn capability_boundaries_json() -> JsonValue {
    json!({
        "can_check": [
            "Transitive module import paths (with TYPE_CHECKING and lazy-import filtering)",
            "Library encapsulation boundaries (direct or transitive, with allow_symbols)",
            "Resolved symbol usage across aliases, re-exports, & inheritance (call/attribute/load)",
            "Call-site argument contracts (kwargs, literal values, f-string/concat SQL, async/loops)",
            "Decorator, parameter-type, return-type, line-budget, & inheritance contracts",
            "Entry-point reachability & dead symbols with dynamic_escapes confidence",
            "Anti-cheating suppression control (inline ignore disabled unless allow_inline_ignore=true)",
            "Custom multi-table joins over the fact tables via read-only Tier 2 SQL (query:)",
        ],
        "cannot_check": [
            "Runtime-computed values or dynamic strings (e.g., eval(user_input))",
            "Path-sensitive control flow & interprocedural taint tracking (use Semgrep / CodeQL)",
            "Full unannotated local variable type inference (use ty / pyright)",
            "Single-file style, formatting, and unused local vars (use Ruff)",
            "Purely syntactic AST pattern rewrites (use ast-grep)",
        ],
    })
}

fn allowed_keys_for_preset(preset: &str) -> Option<&'static [&'static str]> {
    match preset {
        "forbid_import_path" => Some(&[
            "from",
            "from_modules",
            "to",
            "to_modules",
            "exclude_through",
            "ignore_type_checking",
            "ignore_lazy",
            "suggest",
        ]),
        "restrict_import" => Some(&[
            "targets",
            "allow_in",
            "allow_symbols",
            "mode",
            "ignore_type_checking",
            "ignore_lazy",
            "suggest",
        ]),
        "forbid_usage" => Some(&[
            "targets",
            "target_symbols",
            "allow_in",
            "allow_in_modules",
            "forbid_in",
            "forbid_in_modules",
            "kinds",
            "suggest",
        ]),
        "forbid_call" => Some(&[
            "targets",
            "target_symbols",
            "allow_in",
            "allow_in_modules",
            "forbid_in",
            "forbid_in_modules",
            "suggest",
        ]),
        "call_contract" => Some(&[
            "targets",
            "target_symbols",
            "allow_in",
            "allow_in_modules",
            "forbid_in",
            "forbid_in_modules",
            "require_kwargs",
            "forbid_kwargs",
            "require_kwarg_values",
            "forbid_kwarg_values",
            "min_args",
            "max_args",
            "forbid_arg_kinds",
            "forbid_arg_regex",
            "forbid_in_async",
            "forbid_in_loop",
            "suggest",
        ]),
        "require_contract" => Some(&[
            "where",
            "require_any",
            "require_all",
            "forbid",
            "ignore_type_checking",
            "ignore_lazy",
            "suggest",
        ]),
        "dead_symbols" => Some(&[
            "in_modules",
            "exclude_modules",
            "entrypoints",
            "entrypoint_packs",
            "include_kinds",
            "ignore_dunder",
            "ignore_public_all_exports",
            "ignore_nested_functions",
            "downgrade_on_dynamic_escapes",
            "min_confidence",
            "suggest",
        ]),
        _ => None,
    }
}

fn mapping_get<'a>(map: &'a Mapping, key: &str) -> Option<&'a YamlValue> {
    map.get(YamlValue::String(key.to_owned()))
}

fn mapping_string_keys<'a>(
    map: &'a Mapping,
    context: &str,
) -> Result<Vec<(String, &'a YamlValue)>, PywardError> {
    let mut out = Vec::with_capacity(map.len());
    for (k, v) in map {
        let Some(s) = k.as_str() else {
            return Err(PywardError::RuleValidation(format!(
                "{context}: mapping keys must be strings."
            )));
        };
        out.push((s.to_owned(), v));
    }
    Ok(out)
}

fn as_str_list(
    value: &YamlValue,
    field_name: &str,
    rule_id: &str,
) -> Result<Vec<String>, PywardError> {
    if let Some(s) = value.as_str() {
        return Ok(vec![s.to_owned()]);
    }
    if let Some(seq) = value.as_sequence() {
        let mut out = Vec::with_capacity(seq.len());
        for item in seq {
            let Some(s) = item.as_str() else {
                return Err(PywardError::RuleValidation(format!(
                    "Rule '{rule_id}': field '{field_name}' must be a string or list of strings."
                )));
            };
            out.push(s.to_owned());
        }
        return Ok(out);
    }
    Err(PywardError::RuleValidation(format!(
        "Rule '{rule_id}': field '{field_name}' must be a string or list of strings."
    )))
}

fn as_bool(value: &YamlValue, field_name: &str, rule_id: &str) -> Result<bool, PywardError> {
    value.as_bool().ok_or_else(|| {
        PywardError::RuleValidation(format!(
            "Rule '{rule_id}': field '{field_name}' must be a boolean."
        ))
    })
}

fn as_non_neg_int(
    value: &YamlValue,
    field_name: &str,
    rule_id: &str,
    min_val: usize,
) -> Result<usize, PywardError> {
    if value.is_bool() {
        return Err(PywardError::RuleValidation(format!(
            "Rule '{rule_id}': field '{field_name}' must be an integer >= {min_val}."
        )));
    }
    let Some(i) = value.as_i64() else {
        return Err(PywardError::RuleValidation(format!(
            "Rule '{rule_id}': field '{field_name}' must be an integer >= {min_val}."
        )));
    };
    let Ok(u) = usize::try_from(i) else {
        return Err(PywardError::RuleValidation(format!(
            "Rule '{rule_id}': field '{field_name}' must be an integer >= {min_val}."
        )));
    };
    if u < min_val {
        return Err(PywardError::RuleValidation(format!(
            "Rule '{rule_id}': field '{field_name}' must be an integer >= {min_val}."
        )));
    }
    Ok(u)
}

fn yaml_scalar_to_json(val: &YamlValue) -> Option<JsonValue> {
    match val {
        YamlValue::Null => Some(JsonValue::Null),
        YamlValue::Bool(b) => Some(JsonValue::Bool(*b)),
        YamlValue::String(s) => Some(JsonValue::String(s.clone())),
        YamlValue::Number(n) => {
            if let Some(i) = n.as_i64() {
                Some(JsonValue::from(i))
            } else if let Some(u) = n.as_u64() {
                Some(JsonValue::from(u))
            } else {
                n.as_f64()
                    .and_then(serde_json::Number::from_f64)
                    .map(JsonValue::Number)
            }
        }
        _ => None,
    }
}

fn as_scalar_dict(
    value: &YamlValue,
    field_name: &str,
    rule_id: &str,
) -> Result<BTreeMap<String, JsonValue>, PywardError> {
    let Some(map) = value.as_mapping() else {
        return Err(PywardError::RuleValidation(format!(
            "Rule '{rule_id}': field '{field_name}' must be a non-empty mapping."
        )));
    };
    if map.is_empty() {
        return Err(PywardError::RuleValidation(format!(
            "Rule '{rule_id}': field '{field_name}' must be a non-empty mapping."
        )));
    }
    let mut out = BTreeMap::new();
    for (k, v) in map {
        let Some(key_str) = k.as_str() else {
            return Err(PywardError::RuleValidation(format!(
                "Rule '{rule_id}': keys in '{field_name}' must be non-empty strings."
            )));
        };
        if key_str.trim().is_empty() {
            return Err(PywardError::RuleValidation(format!(
                "Rule '{rule_id}': keys in '{field_name}' must be non-empty strings."
            )));
        }
        let Some(scalar) = yaml_scalar_to_json(v) else {
            return Err(PywardError::RuleValidation(format!(
                "Rule '{rule_id}': value for '{field_name}.{key_str}' must be a scalar."
            )));
        };
        out.insert(key_str.to_owned(), scalar);
    }
    Ok(out)
}

fn as_regex_dict(
    value: &YamlValue,
    field_name: &str,
    rule_id: &str,
) -> Result<BTreeMap<String, String>, PywardError> {
    let Some(map) = value.as_mapping() else {
        return Err(PywardError::RuleValidation(format!(
            "Rule '{rule_id}': field '{field_name}' must be a non-empty mapping."
        )));
    };
    if map.is_empty() {
        return Err(PywardError::RuleValidation(format!(
            "Rule '{rule_id}': field '{field_name}' must be a non-empty mapping."
        )));
    }
    let mut out = BTreeMap::new();
    for (k, v) in map {
        let key_str = if let Some(s) = k.as_str() {
            s.to_owned()
        } else if !k.is_bool()
            && let Some(i) = k.as_i64()
        {
            i.to_string()
        } else {
            return Err(PywardError::RuleValidation(format!(
                "Rule '{rule_id}': keys in '{field_name}' must be arg indices or kwarg names."
            )));
        };
        let Some(pat) = v.as_str() else {
            return Err(PywardError::RuleValidation(format!(
                "Rule '{rule_id}': regex for '{field_name}.{key_str}' must be a non-empty string."
            )));
        };
        if pat.is_empty() {
            return Err(PywardError::RuleValidation(format!(
                "Rule '{rule_id}': regex for '{field_name}.{key_str}' must be a non-empty string."
            )));
        }
        if let Err(exc) = regex::Regex::new(pat) {
            return Err(PywardError::RuleValidation(format!(
                "Rule '{rule_id}': invalid regex in '{field_name}.{key_str}': {exc}"
            )));
        }
        out.insert(key_str, pat.to_owned());
    }
    Ok(out)
}

fn validate_clause_dict(
    raw: &YamlValue,
    section: &str,
    rule_id: &str,
) -> Result<BTreeMap<String, ContractClauseValue>, PywardError> {
    let Some(map) = raw.as_mapping() else {
        return Err(PywardError::RuleValidation(format!(
            "Rule '{rule_id}': '{section}' must be a non-empty mapping."
        )));
    };
    if map.is_empty() {
        return Err(PywardError::RuleValidation(format!(
            "Rule '{rule_id}': '{section}' must be a non-empty mapping."
        )));
    }

    let entries = mapping_string_keys(map, &format!("Rule '{rule_id}' '{section}'"))?;
    let mut unknown = Vec::new();
    for (k, _) in &entries {
        if !CONTRACT_CLAUSE_KEYS.contains(&k.as_str()) {
            unknown.push(k.clone());
        }
    }
    unknown.sort();
    if !unknown.is_empty() {
        return Err(PywardError::RuleValidation(format!(
            "Rule '{rule_id}': unknown keys in '{section}': {unknown:?}. Allowed: {CONTRACT_CLAUSE_KEYS:?}."
        )));
    }

    let mut out = BTreeMap::new();
    for (k, v) in entries {
        let parsed = match k.as_str() {
            "decorator_kwarg_values" => ContractClauseValue::ScalarMap(as_scalar_dict(
                v,
                &format!("{section}.{k}"),
                rule_id,
            )?),
            "require_typed_params" | "require_return_annotation" => {
                ContractClauseValue::Bool(as_bool(v, &format!("{section}.{k}"), rule_id)?)
            }
            "max_lines" => ContractClauseValue::PositiveInt(as_non_neg_int(
                v,
                &format!("{section}.{k}"),
                rule_id,
                1,
            )?),
            _ => ContractClauseValue::Patterns(as_str_list(v, &format!("{section}.{k}"), rule_id)?),
        };
        out.insert(k, parsed);
    }
    Ok(out)
}

fn parse_tests(raw_tests: Option<&YamlValue>, rule_id: &str) -> Result<RuleTests, PywardError> {
    let Some(val) = raw_tests else {
        return Ok(RuleTests::default());
    };
    if val.is_null() {
        return Ok(RuleTests::default());
    }
    let Some(map) = val.as_mapping() else {
        return Err(PywardError::RuleValidation(format!(
            "Rule '{rule_id}': 'tests' must be a mapping."
        )));
    };
    let entries = mapping_string_keys(map, &format!("Rule '{rule_id}' 'tests'"))?;
    let mut unknown: Vec<String> = entries
        .iter()
        .map(|(k, _)| k.clone())
        .filter(|k| k != "pass" && k != "fail")
        .collect();
    unknown.sort();
    if !unknown.is_empty() {
        return Err(PywardError::RuleValidation(format!(
            "Rule '{rule_id}': unknown keys in 'tests': {unknown:?}. Allowed: pass, fail."
        )));
    }

    let parse_cases = |items_opt: Option<&YamlValue>,
                       kind: &str|
     -> Result<Vec<RuleTestCase>, PywardError> {
        let Some(items_val) = items_opt else {
            return Ok(Vec::new());
        };
        if items_val.is_null() {
            return Ok(Vec::new());
        }
        let Some(seq) = items_val.as_sequence() else {
            return Err(PywardError::RuleValidation(format!(
                "Rule '{rule_id}': 'tests.{kind}' must be a list."
            )));
        };
        let mut cases = Vec::with_capacity(seq.len());
        for (idx, item) in seq.iter().enumerate() {
            let Some(item_map) = item.as_mapping() else {
                return Err(PywardError::RuleValidation(format!(
                    "Rule '{rule_id}': 'tests.{kind}[{idx}]' must be a mapping."
                )));
            };
            let item_entries =
                mapping_string_keys(item_map, &format!("Rule '{rule_id}' 'tests.{kind}[{idx}]'"))?;
            let bad_keys: Vec<String> = item_entries
                .iter()
                .map(|(k, _)| k.clone())
                .filter(|k| k != "name" && k != "files" && !(kind == "fail" && k == "expect"))
                .collect();
            if !bad_keys.is_empty() {
                return Err(PywardError::RuleValidation(format!(
                    "Rule '{rule_id}': unknown keys in 'tests.{kind}[{idx}]': {bad_keys:?}."
                )));
            }
            let Some(name) = mapping_get(item_map, "name").and_then(YamlValue::as_str) else {
                return Err(PywardError::RuleValidation(format!(
                    "Rule '{rule_id}': 'tests.{kind}[{idx}].name' must be a non-empty string."
                )));
            };
            if name.trim().is_empty() {
                return Err(PywardError::RuleValidation(format!(
                    "Rule '{rule_id}': 'tests.{kind}[{idx}].name' must be a non-empty string."
                )));
            }
            let Some(files_map) = mapping_get(item_map, "files").and_then(YamlValue::as_mapping)
            else {
                return Err(PywardError::RuleValidation(format!(
                    "Rule '{rule_id}': 'tests.{kind}[{idx}].files' must map paths to source strings."
                )));
            };
            let mut files = BTreeMap::new();
            for (fk, fv) in files_map {
                let (Some(path_str), Some(src_str)) = (fk.as_str(), fv.as_str()) else {
                    return Err(PywardError::RuleValidation(format!(
                        "Rule '{rule_id}': 'tests.{kind}[{idx}].files' must map paths to source strings."
                    )));
                };
                files.insert(path_str.to_owned(), src_str.to_owned());
            }

            let mut expects = Vec::new();
            if kind == "fail"
                && let Some(raw_exp) = mapping_get(item_map, "expect")
                && !raw_exp.is_null()
            {
                let Some(exp_seq) = raw_exp.as_sequence() else {
                    return Err(PywardError::RuleValidation(format!(
                        "Rule '{rule_id}': 'tests.fail[{idx}].expect' must be a list."
                    )));
                };
                for exp_item in exp_seq {
                    let Some(exp_map) = exp_item.as_mapping() else {
                        return Err(PywardError::RuleValidation(format!(
                            "Rule '{rule_id}': expect entry in '{name}' must be a mapping."
                        )));
                    };
                    let exp_entries =
                        mapping_string_keys(exp_map, &format!("Rule '{rule_id}' expect"))?;
                    let bad_exp: Vec<String> = exp_entries
                        .iter()
                        .map(|(k, _)| k.clone())
                        .filter(|k| {
                            !matches!(
                                k.as_str(),
                                "rule"
                                    | "file"
                                    | "symbol"
                                    | "line"
                                    | "confidence"
                                    | "witness_modules"
                            )
                        })
                        .collect();
                    if !bad_exp.is_empty() {
                        return Err(PywardError::RuleValidation(format!(
                            "Rule '{rule_id}': unknown expect keys in '{name}': {bad_exp:?}."
                        )));
                    }
                    let wm = if let Some(wm_val) = mapping_get(exp_map, "witness_modules") {
                        if wm_val.is_null() {
                            None
                        } else {
                            let Some(seq) = wm_val.as_sequence() else {
                                return Err(PywardError::RuleValidation(format!(
                                    "Rule '{rule_id}': witness_modules in '{name}' must be a list of strings."
                                )));
                            };
                            let mut mods = Vec::with_capacity(seq.len());
                            for item in seq {
                                let Some(s) = item.as_str() else {
                                    return Err(PywardError::RuleValidation(format!(
                                        "Rule '{rule_id}': witness_modules in '{name}' must be a list of strings."
                                    )));
                                };
                                mods.push(s.to_owned());
                            }
                            Some(mods)
                        }
                    } else {
                        None
                    };
                    let opt_str = |key: &str| -> Result<Option<String>, PywardError> {
                        let Some(val) = mapping_get(exp_map, key) else {
                            return Ok(None);
                        };
                        if val.is_null() {
                            return Ok(None);
                        }
                        let Some(s) = val.as_str() else {
                            return Err(PywardError::RuleValidation(format!(
                                "Rule '{rule_id}': expect.{key} in '{name}' must be a string."
                            )));
                        };
                        Ok(Some(s.to_owned()))
                    };
                    let exp_line = if let Some(val) = mapping_get(exp_map, "line") {
                        if val.is_null() {
                            None
                        } else {
                            let Some(num) = val.as_i64() else {
                                return Err(PywardError::RuleValidation(format!(
                                    "Rule '{rule_id}': expect.line in '{name}' must be a positive integer."
                                )));
                            };
                            if num < 1 {
                                return Err(PywardError::RuleValidation(format!(
                                    "Rule '{rule_id}': expect.line in '{name}' must be >= 1."
                                )));
                            }
                            let Ok(line_usize) = usize::try_from(num) else {
                                return Err(PywardError::RuleValidation(format!(
                                    "Rule '{rule_id}': expect.line in '{name}' is out of range."
                                )));
                            };
                            Some(line_usize)
                        }
                    } else {
                        None
                    };
                    expects.push(RuleTestExpect {
                        rule: opt_str("rule")?,
                        file: opt_str("file")?,
                        symbol: opt_str("symbol")?,
                        line: exp_line,
                        confidence: opt_str("confidence")?,
                        witness_modules: wm,
                    });
                }
            }

            cases.push(RuleTestCase {
                name: name.to_owned(),
                files,
                expect: expects,
            });
        }
        Ok(cases)
    };

    Ok(RuleTests {
        pass_cases: parse_cases(mapping_get(map, "pass"), "pass")?,
        fail_cases: parse_cases(mapping_get(map, "fail"), "fail")?,
    })
}

fn pick_alias<'a>(
    cfg: &'a BTreeMap<String, YamlValue>,
    short_key: &str,
    long_key: &str,
    rule_id: &str,
    required: bool,
    preset: &str,
) -> Result<Option<&'a YamlValue>, PywardError> {
    let has_short = cfg.contains_key(short_key);
    let has_long = cfg.contains_key(long_key);
    if has_short && has_long {
        return Err(PywardError::RuleValidation(format!(
            "Rule '{rule_id}': specify either '{short_key}' or '{long_key}', not both."
        )));
    }
    if let Some(v) = cfg.get(short_key) {
        return Ok(Some(v));
    }
    if let Some(v) = cfg.get(long_key) {
        return Ok(Some(v));
    }
    if required {
        return Err(PywardError::RuleValidation(format!(
            "Rule '{rule_id}': '{preset}' requires '{short_key}' (or '{long_key}')."
        )));
    }
    Ok(None)
}

fn normalize_preset_config(
    preset: &str,
    cfg: &BTreeMap<String, YamlValue>,
    rule_id: &str,
) -> Result<PresetConfig, PywardError> {
    match preset {
        "forbid_import_path" => {
            let raw_from = pick_alias(cfg, "from", "from_modules", rule_id, true, preset)?
                .ok_or_else(|| PywardError::RuleValidation("missing from".to_owned()))?;
            let raw_to = pick_alias(cfg, "to", "to_modules", rule_id, true, preset)?
                .ok_or_else(|| PywardError::RuleValidation("missing to".to_owned()))?;
            let exclude_through = match cfg.get("exclude_through") {
                Some(v) => as_str_list(v, "exclude_through", rule_id)?,
                None => Vec::new(),
            };
            let ignore_type_checking = match cfg.get("ignore_type_checking") {
                Some(v) => as_bool(v, "ignore_type_checking", rule_id)?,
                None => true,
            };
            let ignore_lazy = match cfg.get("ignore_lazy") {
                Some(v) => as_bool(v, "ignore_lazy", rule_id)?,
                None => false,
            };
            Ok(PresetConfig::ForbidImportPath(ForbidImportPathConfig {
                from_modules: as_str_list(raw_from, "from", rule_id)?,
                to_modules: as_str_list(raw_to, "to", rule_id)?,
                exclude_through,
                ignore_type_checking,
                ignore_lazy,
            }))
        }
        "restrict_import" => {
            let (Some(raw_targets), Some(raw_allow)) = (cfg.get("targets"), cfg.get("allow_in"))
            else {
                return Err(PywardError::RuleValidation(format!(
                    "Rule '{rule_id}': 'restrict_import' requires 'targets' and 'allow_in'."
                )));
            };
            let mode = match cfg.get("mode") {
                Some(v) => {
                    let Some(m) = v.as_str() else {
                        return Err(PywardError::RuleValidation(format!(
                            "Rule '{rule_id}': invalid restrict_import mode. Allowed: {VALID_RESTRICT_MODES:?}."
                        )));
                    };
                    if !VALID_RESTRICT_MODES.contains(&m) {
                        return Err(PywardError::RuleValidation(format!(
                            "Rule '{rule_id}': invalid restrict_import mode '{m}'. Allowed: {VALID_RESTRICT_MODES:?}."
                        )));
                    }
                    m.to_owned()
                }
                None => "direct".to_owned(),
            };
            let allow_symbols = match cfg.get("allow_symbols") {
                Some(v) => as_str_list(v, "allow_symbols", rule_id)?,
                None => Vec::new(),
            };
            let ignore_type_checking = match cfg.get("ignore_type_checking") {
                Some(v) => as_bool(v, "ignore_type_checking", rule_id)?,
                None => true,
            };
            let ignore_lazy = match cfg.get("ignore_lazy") {
                Some(v) => as_bool(v, "ignore_lazy", rule_id)?,
                None => false,
            };
            Ok(PresetConfig::RestrictImport(RestrictImportConfig {
                targets: as_str_list(raw_targets, "targets", rule_id)?,
                allow_in: as_str_list(raw_allow, "allow_in", rule_id)?,
                allow_symbols,
                mode,
                ignore_type_checking,
                ignore_lazy,
            }))
        }
        "forbid_usage" | "forbid_call" => {
            let raw_targets = pick_alias(cfg, "targets", "target_symbols", rule_id, true, preset)?
                .ok_or_else(|| PywardError::RuleValidation("missing targets".to_owned()))?;
            let raw_allow =
                pick_alias(cfg, "allow_in", "allow_in_modules", rule_id, false, preset)?;
            let raw_forbid = pick_alias(
                cfg,
                "forbid_in",
                "forbid_in_modules",
                rule_id,
                false,
                preset,
            )?;
            let kinds = if preset == "forbid_call" {
                vec!["call".to_owned()]
            } else {
                match cfg.get("kinds") {
                    Some(v) => {
                        let parsed = as_str_list(v, "kinds", rule_id)?;
                        let invalid: Vec<&String> = parsed
                            .iter()
                            .filter(|k| !VALID_USAGE_KINDS.contains(&k.as_str()))
                            .collect();
                        if !invalid.is_empty() || parsed.is_empty() {
                            return Err(PywardError::RuleValidation(format!(
                                "Rule '{rule_id}': invalid kinds {invalid:?}. Allowed: {VALID_USAGE_KINDS:?}."
                            )));
                        }
                        parsed
                    }
                    None => VALID_USAGE_KINDS.iter().map(|&s| s.to_owned()).collect(),
                }
            };
            Ok(PresetConfig::ForbidUsage(ForbidUsageConfig {
                target_symbols: as_str_list(raw_targets, "targets", rule_id)?,
                allow_in_modules: match raw_allow {
                    Some(v) => as_str_list(v, "allow_in", rule_id)?,
                    None => Vec::new(),
                },
                forbid_in_modules: match raw_forbid {
                    Some(v) => as_str_list(v, "forbid_in", rule_id)?,
                    None => Vec::new(),
                },
                kinds,
            }))
        }
        "call_contract" => {
            let raw_targets = pick_alias(cfg, "targets", "target_symbols", rule_id, true, preset)?
                .ok_or_else(|| PywardError::RuleValidation("missing targets".to_owned()))?;
            let raw_allow =
                pick_alias(cfg, "allow_in", "allow_in_modules", rule_id, false, preset)?;
            let raw_forbid = pick_alias(
                cfg,
                "forbid_in",
                "forbid_in_modules",
                rule_id,
                false,
                preset,
            )?;

            let constraint_keys = [
                "require_kwargs",
                "forbid_kwargs",
                "require_kwarg_values",
                "forbid_kwarg_values",
                "min_args",
                "max_args",
                "forbid_arg_kinds",
                "forbid_arg_regex",
                "forbid_in_async",
                "forbid_in_loop",
            ];
            if !constraint_keys.iter().any(|k| cfg.contains_key(*k)) {
                return Err(PywardError::RuleValidation(format!(
                    "Rule '{rule_id}': 'call_contract' requires at least one constraint ({constraint_keys:?})."
                )));
            }

            let forbid_arg_kinds = match cfg.get("forbid_arg_kinds") {
                Some(v) => {
                    let list = as_str_list(v, "forbid_arg_kinds", rule_id)?;
                    let bad: Vec<&String> = list
                        .iter()
                        .filter(|k| !VALID_ARG_KINDS.contains(&k.as_str()))
                        .collect();
                    if !bad.is_empty() {
                        return Err(PywardError::RuleValidation(format!(
                            "Rule '{rule_id}': invalid forbid_arg_kinds {bad:?}. Allowed: {VALID_ARG_KINDS:?}."
                        )));
                    }
                    list
                }
                None => Vec::new(),
            };

            Ok(PresetConfig::CallContract(CallContractConfig {
                target_symbols: as_str_list(raw_targets, "targets", rule_id)?,
                allow_in_modules: match raw_allow {
                    Some(v) => as_str_list(v, "allow_in", rule_id)?,
                    None => Vec::new(),
                },
                forbid_in_modules: match raw_forbid {
                    Some(v) => as_str_list(v, "forbid_in", rule_id)?,
                    None => Vec::new(),
                },
                require_kwargs: match cfg.get("require_kwargs") {
                    Some(v) => as_str_list(v, "require_kwargs", rule_id)?,
                    None => Vec::new(),
                },
                forbid_kwargs: match cfg.get("forbid_kwargs") {
                    Some(v) => as_str_list(v, "forbid_kwargs", rule_id)?,
                    None => Vec::new(),
                },
                require_kwarg_values: match cfg.get("require_kwarg_values") {
                    Some(v) => as_scalar_dict(v, "require_kwarg_values", rule_id)?,
                    None => BTreeMap::new(),
                },
                forbid_kwarg_values: match cfg.get("forbid_kwarg_values") {
                    Some(v) => as_scalar_dict(v, "forbid_kwarg_values", rule_id)?,
                    None => BTreeMap::new(),
                },
                min_args: match cfg.get("min_args") {
                    Some(v) => Some(as_non_neg_int(v, "min_args", rule_id, 0)?),
                    None => None,
                },
                max_args: match cfg.get("max_args") {
                    Some(v) => Some(as_non_neg_int(v, "max_args", rule_id, 0)?),
                    None => None,
                },
                forbid_arg_kinds,
                forbid_arg_regex: match cfg.get("forbid_arg_regex") {
                    Some(v) => as_regex_dict(v, "forbid_arg_regex", rule_id)?,
                    None => BTreeMap::new(),
                },
                forbid_in_async: match cfg.get("forbid_in_async") {
                    Some(v) => as_bool(v, "forbid_in_async", rule_id)?,
                    None => false,
                },
                forbid_in_loop: match cfg.get("forbid_in_loop") {
                    Some(v) => as_bool(v, "forbid_in_loop", rule_id)?,
                    None => false,
                },
            }))
        }
        "require_contract" => {
            let Some(where_map) = cfg.get("where").and_then(YamlValue::as_mapping) else {
                return Err(PywardError::RuleValidation(format!(
                    "Rule '{rule_id}': 'require_contract' requires a non-empty 'where' mapping."
                )));
            };
            if where_map.is_empty() {
                return Err(PywardError::RuleValidation(format!(
                    "Rule '{rule_id}': 'require_contract' requires a non-empty 'where' mapping."
                )));
            }
            let where_entries =
                mapping_string_keys(where_map, &format!("Rule '{rule_id}' 'where'"))?;
            let unknown_where: Vec<String> = where_entries
                .iter()
                .map(|(k, _)| k.clone())
                .filter(|k| !CONTRACT_WHERE_KEYS.contains(&k.as_str()))
                .collect();
            if !unknown_where.is_empty() {
                return Err(PywardError::RuleValidation(format!(
                    "Rule '{rule_id}': unknown keys in 'where': {unknown_where:?}. Allowed: {CONTRACT_WHERE_KEYS:?}."
                )));
            }
            let mut where_filter = BTreeMap::new();
            for (k, v) in where_entries {
                where_filter.insert(k.clone(), as_str_list(v, &format!("where.{k}"), rule_id)?);
            }

            if !cfg.contains_key("require_any")
                && !cfg.contains_key("require_all")
                && !cfg.contains_key("forbid")
            {
                return Err(PywardError::RuleValidation(format!(
                    "Rule '{rule_id}': 'require_contract' needs at least one of 'require_any', 'require_all', or 'forbid'."
                )));
            }

            let require_any = match cfg.get("require_any") {
                Some(v) => validate_clause_dict(v, "require_any", rule_id)?,
                None => BTreeMap::new(),
            };
            let require_all = match cfg.get("require_all") {
                Some(v) => validate_clause_dict(v, "require_all", rule_id)?,
                None => BTreeMap::new(),
            };
            let forbid = match cfg.get("forbid") {
                Some(v) => validate_clause_dict(v, "forbid", rule_id)?,
                None => BTreeMap::new(),
            };
            let ignore_type_checking = match cfg.get("ignore_type_checking") {
                Some(v) => as_bool(v, "ignore_type_checking", rule_id)?,
                None => true,
            };
            let ignore_lazy = match cfg.get("ignore_lazy") {
                Some(v) => as_bool(v, "ignore_lazy", rule_id)?,
                None => false,
            };
            Ok(PresetConfig::RequireContract(RequireContractConfig {
                where_filter,
                require_any,
                require_all,
                forbid,
                ignore_type_checking,
                ignore_lazy,
            }))
        }
        "dead_symbols" => {
            let mut ep_norm = BTreeMap::new();
            if let Some(ep_val) = cfg.get("entrypoints") {
                let Some(ep_map) = ep_val.as_mapping() else {
                    return Err(PywardError::RuleValidation(format!(
                        "Rule '{rule_id}': 'dead_symbols.entrypoints' must be a mapping."
                    )));
                };
                let ep_entries =
                    mapping_string_keys(ep_map, &format!("Rule '{rule_id}' 'entrypoints'"))?;
                let unknown_ep: Vec<String> = ep_entries
                    .iter()
                    .map(|(k, _)| k.clone())
                    .filter(|k| !DEAD_ENTRYPOINT_KEYS.contains(&k.as_str()))
                    .collect();
                if !unknown_ep.is_empty() {
                    return Err(PywardError::RuleValidation(format!(
                        "Rule '{rule_id}': unknown keys in 'entrypoints': {unknown_ep:?}."
                    )));
                }
                for key in DEAD_ENTRYPOINT_KEYS {
                    let list = match mapping_get(ep_map, key) {
                        Some(v) => as_str_list(v, &format!("entrypoints.{key}"), rule_id)?,
                        None => Vec::new(),
                    };
                    ep_norm.insert(key.to_owned(), list);
                }
            } else {
                for key in DEAD_ENTRYPOINT_KEYS {
                    ep_norm.insert(key.to_owned(), Vec::new());
                }
            }

            let min_confidence = match cfg.get("min_confidence") {
                Some(v) => {
                    let Some(s) = v.as_str() else {
                        return Err(PywardError::RuleValidation(format!(
                            "Rule '{rule_id}': invalid min_confidence. Allowed: {VALID_CONFIDENCES:?}."
                        )));
                    };
                    if !VALID_CONFIDENCES.contains(&s) {
                        return Err(PywardError::RuleValidation(format!(
                            "Rule '{rule_id}': invalid min_confidence '{s}'. Allowed: {VALID_CONFIDENCES:?}."
                        )));
                    }
                    s.to_owned()
                }
                None => "high".to_owned(),
            };

            Ok(PresetConfig::DeadSymbols(DeadSymbolsConfig {
                in_modules: match cfg.get("in_modules") {
                    Some(v) => as_str_list(v, "in_modules", rule_id)?,
                    None => Vec::new(),
                },
                exclude_modules: match cfg.get("exclude_modules") {
                    Some(v) => as_str_list(v, "exclude_modules", rule_id)?,
                    None => Vec::new(),
                },
                entrypoints: ep_norm,
                entrypoint_packs: match cfg.get("entrypoint_packs") {
                    Some(v) => as_str_list(v, "entrypoint_packs", rule_id)?,
                    None => Vec::new(),
                },
                include_kinds: match cfg.get("include_kinds") {
                    Some(v) => as_str_list(v, "include_kinds", rule_id)?,
                    None => vec![
                        "function".to_owned(),
                        "async_function".to_owned(),
                        "class".to_owned(),
                        "method".to_owned(),
                    ],
                },
                ignore_dunder: match cfg.get("ignore_dunder") {
                    Some(v) => as_bool(v, "ignore_dunder", rule_id)?,
                    None => true,
                },
                ignore_public_all_exports: match cfg.get("ignore_public_all_exports") {
                    Some(v) => as_bool(v, "ignore_public_all_exports", rule_id)?,
                    None => true,
                },
                ignore_nested_functions: match cfg.get("ignore_nested_functions") {
                    Some(v) => as_bool(v, "ignore_nested_functions", rule_id)?,
                    None => true,
                },
                downgrade_on_dynamic_escapes: match cfg.get("downgrade_on_dynamic_escapes") {
                    Some(v) => as_bool(v, "downgrade_on_dynamic_escapes", rule_id)?,
                    None => true,
                },
                min_confidence,
            }))
        }
        _ => Err(PywardError::RuleValidation(format!(
            "Rule '{rule_id}': unsupported preset '{preset}'."
        ))),
    }
}

/// Validate and normalize a single YAML rule mapping into `RuleSpec`.
pub fn validate_rule_value(
    raw_val: &YamlValue,
    source_path: Option<&str>,
) -> Result<RuleSpec, PywardError> {
    let Some(raw) = raw_val.as_mapping() else {
        return Err(PywardError::RuleValidation(format!(
            "{}: rule must be a mapping.",
            source_path.unwrap_or("<rule>")
        )));
    };
    let entries = mapping_string_keys(raw, source_path.unwrap_or("<rule>"))?;

    let rule_id = mapping_get(raw, "id")
        .and_then(YamlValue::as_str)
        .map(str::to_owned)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| {
            PywardError::RuleValidation(format!(
                "{}: rule must have a non-empty string 'id'.",
                source_path.unwrap_or("<rule>")
            ))
        })?;

    let severity = match mapping_get(raw, "severity") {
        Some(v) => {
            let Some(s) = v.as_str() else {
                return Err(PywardError::RuleValidation(format!(
                    "Rule '{rule_id}': invalid severity. Allowed: {VALID_SEVERITIES:?}."
                )));
            };
            if !VALID_SEVERITIES.contains(&s) {
                return Err(PywardError::RuleValidation(format!(
                    "Rule '{rule_id}': invalid severity '{s}'. Allowed: {VALID_SEVERITIES:?}."
                )));
            }
            s.to_owned()
        }
        None => "error".to_owned(),
    };

    let message = mapping_get(raw, "message")
        .and_then(YamlValue::as_str)
        .map(str::to_owned)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| {
            PywardError::RuleValidation(format!(
                "Rule '{rule_id}': 'message' must be a non-empty string."
            ))
        })?;

    let description = match mapping_get(raw, "description") {
        Some(v) if !v.is_null() => {
            let Some(s) = v.as_str() else {
                return Err(PywardError::RuleValidation(format!(
                    "Rule '{rule_id}': 'description' must be a string."
                )));
            };
            Some(s.to_owned())
        }
        _ => None,
    };

    let kind_val = mapping_get(raw, "kind").filter(|v| !v.is_null());
    let preset_val = mapping_get(raw, "preset").filter(|v| !v.is_null());
    if kind_val.is_some() && preset_val.is_some() {
        return Err(PywardError::RuleValidation(format!(
            "Rule '{rule_id}': specify either 'kind' or 'preset', not both."
        )));
    }
    let preset_node = kind_val.or(preset_val);
    let query_node = mapping_get(raw, "query").filter(|v| !v.is_null());
    if preset_node.is_some() && query_node.is_some() {
        return Err(PywardError::RuleValidation(format!(
            "Rule '{rule_id}': 'kind'/'preset' and 'query' are mutually exclusive."
        )));
    }
    if preset_node.is_none() && query_node.is_none() {
        return Err(PywardError::RuleValidation(format!(
            "Rule '{rule_id}': must specify either 'kind' (Tier 1) or 'query' (Tier 2 SQL)."
        )));
    }

    let tests = parse_tests(mapping_get(raw, "tests"), &rule_id)?;
    let top_suggest = match mapping_get(raw, "suggest") {
        Some(v) if !v.is_null() => {
            let Some(s) = v.as_str() else {
                return Err(PywardError::RuleValidation(format!(
                    "Rule '{rule_id}': 'suggest' must be a string."
                )));
            };
            Some(s.to_owned())
        }
        _ => None,
    };
    let allow_inline_ignore = match mapping_get(raw, "allow_inline_ignore") {
        Some(v) => as_bool(v, "allow_inline_ignore", &rule_id)?,
        None => false,
    };
    let require_ignore_reason = match mapping_get(raw, "require_ignore_reason") {
        Some(v) => as_bool(v, "require_ignore_reason", &rule_id)?,
        None => true,
    };

    if let Some(qn) = query_node {
        let Some(query_str) = qn.as_str().filter(|s| !s.trim().is_empty()) else {
            return Err(PywardError::RuleValidation(format!(
                "Rule '{rule_id}': 'query' must be a non-empty SQL string."
            )));
        };
        if mapping_get(raw, "config").is_some_and(|v| !v.is_null()) {
            return Err(PywardError::RuleValidation(format!(
                "Rule '{rule_id}': 'config' cannot be used with a Tier 2 SQL 'query'."
            )));
        }
        let unknown_top: Vec<String> = entries
            .iter()
            .map(|(k, _)| k.clone())
            .filter(|k| !TOP_LEVEL_META_KEYS.contains(&k.as_str()))
            .collect();
        if !unknown_top.is_empty() {
            return Err(PywardError::RuleValidation(format!(
                "Rule '{rule_id}': unknown keys {unknown_top:?}."
            )));
        }
        return Ok(RuleSpec {
            id: rule_id,
            severity,
            message,
            preset: None,
            config: None,
            query: Some(query_str.to_owned()),
            suggest: top_suggest,
            description,
            allow_inline_ignore,
            require_ignore_reason,
            tests,
            source_path: source_path.map(ToOwned::to_owned),
        });
    }

    let Some(preset_str) = preset_node.and_then(YamlValue::as_str) else {
        return Err(PywardError::RuleValidation(format!(
            "Rule '{rule_id}': 'kind'/'preset' must be a string."
        )));
    };
    let Some(allowed_keys) = allowed_keys_for_preset(preset_str) else {
        return Err(PywardError::RuleValidation(format!(
            "Rule '{rule_id}': unknown preset '{preset_str}'."
        )));
    };

    let mut merged_cfg: BTreeMap<String, YamlValue> = BTreeMap::new();
    if let Some(nested_val) = mapping_get(raw, "config")
        && !nested_val.is_null()
    {
        let Some(nested_map) = nested_val.as_mapping() else {
            return Err(PywardError::RuleValidation(format!(
                "Rule '{rule_id}': 'config' must be a mapping."
            )));
        };
        let nested_entries =
            mapping_string_keys(nested_map, &format!("Rule '{rule_id}' 'config'"))?;
        let unknown_nested: Vec<String> = nested_entries
            .iter()
            .map(|(k, _)| k.clone())
            .filter(|k| !allowed_keys.contains(&k.as_str()))
            .collect();
        if !unknown_nested.is_empty() {
            return Err(PywardError::RuleValidation(format!(
                "Rule '{rule_id}': unknown config keys for preset '{preset_str}': {unknown_nested:?}."
            )));
        }
        for (k, v) in nested_entries {
            merged_cfg.insert(k, v.clone());
        }
    }

    for (key, val) in entries {
        if TOP_LEVEL_META_KEYS.contains(&key.as_str()) {
            continue;
        }
        if !allowed_keys.contains(&key.as_str()) {
            return Err(PywardError::RuleValidation(format!(
                "Rule '{rule_id}': unknown key '{key}' for preset '{preset_str}'. Allowed keys: {allowed_keys:?}."
            )));
        }
        if merged_cfg.contains_key(&key) {
            return Err(PywardError::RuleValidation(format!(
                "Rule '{rule_id}': key '{key}' specified both at top-level and inside 'config'."
            )));
        }
        merged_cfg.insert(key, val.clone());
    }

    let suggest = match merged_cfg.remove("suggest") {
        Some(v) if !v.is_null() => {
            let Some(s) = v.as_str() else {
                return Err(PywardError::RuleValidation(format!(
                    "Rule '{rule_id}': 'suggest' must be a string."
                )));
            };
            Some(s.to_owned())
        }
        _ => top_suggest,
    };

    let norm_cfg = normalize_preset_config(preset_str, &merged_cfg, &rule_id)?;
    Ok(RuleSpec {
        id: rule_id,
        severity,
        message,
        preset: Some(preset_str.to_owned()),
        config: Some(norm_cfg),
        query: None,
        suggest,
        description,
        allow_inline_ignore,
        require_ignore_reason,
        tests,
        source_path: source_path.map(ToOwned::to_owned),
    })
}

fn load_yaml_bundle(
    file_path: &Path,
) -> Result<(Vec<RuleSpec>, BTreeMap<String, RuleTests>), PywardError> {
    let content = fs::read_to_string(file_path).map_err(|exc| {
        PywardError::RuleValidation(format!(
            "{}: failed to load YAML: {exc}",
            file_path.display()
        ))
    })?;
    let parsed: YamlValue = serde_yaml::from_str(&content).map_err(|exc| {
        PywardError::RuleValidation(format!(
            "{}: failed to load YAML: {exc}",
            file_path.display()
        ))
    })?;

    if parsed.is_null() {
        return Ok((Vec::new(), BTreeMap::new()));
    }
    let Some(map) = parsed.as_mapping() else {
        return Err(PywardError::RuleValidation(format!(
            "{}: top-level YAML must be a mapping.",
            file_path.display()
        )));
    };
    let entries = mapping_string_keys(map, &file_path.display().to_string())?;
    let path_str = file_path.to_string_lossy().into_owned();

    if let Some(raw_map_val) = mapping_get(map, "rule_tests") {
        let extra: Vec<String> = entries
            .iter()
            .map(|(k, _)| k.clone())
            .filter(|k| k != "rule_tests")
            .collect();
        if !extra.is_empty() {
            return Err(PywardError::RuleValidation(format!(
                "{path_str}: companion test file may only contain 'rule_tests', found {extra:?}."
            )));
        }
        let Some(raw_map) = raw_map_val.as_mapping() else {
            return Err(PywardError::RuleValidation(format!(
                "{path_str}: 'rule_tests' must map rule IDs to tests."
            )));
        };
        let mut test_map = BTreeMap::new();
        for (rid_k, raw_t) in raw_map {
            let rid = rid_k
                .as_str()
                .map_or_else(|| format!("{rid_k:?}"), ToOwned::to_owned);
            test_map.insert(rid.clone(), parse_tests(Some(raw_t), &rid)?);
        }
        return Ok((Vec::new(), test_map));
    }

    if let Some(raw_list_val) = mapping_get(map, "rules") {
        let extra: Vec<String> = entries
            .iter()
            .map(|(k, _)| k.clone())
            .filter(|k| k != "rules")
            .collect();
        if !extra.is_empty() {
            return Err(PywardError::RuleValidation(format!(
                "{path_str}: multi-rule file may only contain 'rules', found {extra:?}."
            )));
        }
        let Some(seq) = raw_list_val.as_sequence() else {
            return Err(PywardError::RuleValidation(format!(
                "{path_str}: 'rules' must be a list."
            )));
        };
        let mut rules = Vec::with_capacity(seq.len());
        for item in seq {
            rules.push(validate_rule_value(item, Some(&path_str))?);
        }
        return Ok((rules, BTreeMap::new()));
    }

    Ok((
        vec![validate_rule_value(&parsed, Some(&path_str))?],
        BTreeMap::new(),
    ))
}

fn merge_companion_tests(
    rules: &mut [RuleSpec],
    test_maps: Vec<BTreeMap<String, RuleTests>>,
) -> Result<(), PywardError> {
    let mut index_by_id: BTreeMap<String, usize> = BTreeMap::new();
    for (idx, rule) in rules.iter().enumerate() {
        index_by_id.insert(rule.id.clone(), idx);
    }
    for test_map in test_maps {
        for (rule_id, companion_tests) in test_map {
            let Some(&idx) = index_by_id.get(&rule_id) else {
                return Err(PywardError::RuleValidation(format!(
                    "Companion 'rule_tests' references unknown rule id '{rule_id}'."
                )));
            };
            rules[idx]
                .tests
                .pass_cases
                .extend(companion_tests.pass_cases);
            rules[idx]
                .tests
                .fail_cases
                .extend(companion_tests.fail_cases);
        }
    }
    Ok(())
}

fn collect_yaml_files_recursive(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), PywardError> {
    for entry_res in fs::read_dir(dir)? {
        let entry = entry_res?;
        let path = entry.path();
        let ftype = entry.file_type()?;
        if ftype.is_dir() {
            collect_yaml_files_recursive(&path, out)?;
        } else if ftype.is_file()
            && path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| matches!(e, "yaml" | "yml"))
        {
            out.push(path);
        }
    }
    Ok(())
}

/// Load rules from a single YAML file or recursively from a directory.
pub fn load_rules(
    path: &Path,
    include_companion_tests: bool,
) -> Result<Vec<RuleSpec>, PywardError> {
    let mut rules: Vec<RuleSpec> = Vec::new();
    let mut test_maps: Vec<BTreeMap<String, RuleTests>> = Vec::new();

    if path.is_file() {
        let (file_rules, file_tests) = load_yaml_bundle(path)?;
        if !file_tests.is_empty() && file_rules.is_empty() {
            return Err(PywardError::RuleValidation(format!(
                "{}: contains 'rule_tests' without rule definitions; pass its directory or the rules YAML file.",
                path.display()
            )));
        }
        rules.extend(file_rules);
        if include_companion_tests && let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
            for suffix in [".yaml", ".yml"] {
                let sibling = path.with_file_name(format!("{stem}_test{suffix}"));
                if sibling.is_file() {
                    let (_, sib_tests) = load_yaml_bundle(&sibling)?;
                    if !sib_tests.is_empty() {
                        test_maps.push(sib_tests);
                    }
                }
            }
        }
    } else if path.is_dir() {
        let mut yaml_files = Vec::new();
        collect_yaml_files_recursive(path, &mut yaml_files)?;
        yaml_files.sort();
        for yf in yaml_files {
            let (file_rules, file_tests) = load_yaml_bundle(&yf)?;
            rules.extend(file_rules);
            if include_companion_tests && !file_tests.is_empty() {
                test_maps.push(file_tests);
            }
        }
    } else {
        return Err(PywardError::RuleValidation(format!(
            "Rules path does not exist: {}",
            path.display()
        )));
    }

    let mut seen_ids = BTreeSet::new();
    for rule in &rules {
        if !seen_ids.insert(rule.id.as_str()) {
            return Err(PywardError::RuleValidation(format!(
                "Duplicate rule id '{}' found.",
                rule.id
            )));
        }
    }

    merge_companion_tests(&mut rules, test_maps)?;
    Ok(rules)
}
