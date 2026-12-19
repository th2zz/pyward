use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::fs;
use std::path::Path;

use regex::Regex;
use serde_json::Value;

use crate::diagnostics::{Diagnostic, Location, UncertaintyNote, WitnessHop};
use crate::entrypoints::{BUILTIN_PACKS, populate_entrypoints};
use crate::error::PywardError;
use crate::globmatch::{fnmatch_case, match_any, match_module, match_symbol};
use crate::models::{
    EntrypointMap, RawSymbol, ResolvedDecorator, ResolvedInherit, ResolvedParameter, ResolvedRef,
    ResolvedWorkspace, WorkspaceSlices,
};
use crate::rules::{
    CallContractConfig, ContractClauseValue, DeadSymbolsConfig, ForbidImportPathConfig,
    ForbidUsageConfig, PresetConfig, RequireContractConfig, RestrictImportConfig, RuleSpec,
};
use crate::store::FactStore;
use crate::suppressions::apply_suppressions;

fn confidence_rank(conf: &str) -> u8 {
    match conf {
        "low" => 1,
        "medium" => 2,
        "high" => 3,
        _ => 0,
    }
}

fn val_str(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Null => None,
        Value::Bool(b) => Some(if *b { "True" } else { "False" }.to_owned()),
        other => Some(other.to_string()),
    }
}

fn val_usize(v: &Value, default: usize) -> usize {
    v.as_i64()
        .and_then(|i| usize::try_from(i).ok())
        .unwrap_or(default)
}

type ImportHop<'a> = (&'a str, &'a str, &'a str, usize, usize);
type ModImportEdge<'a> = (&'a str, bool, &'a str, usize, usize);

struct SnippetReader<'a> {
    root: &'a Path,
    cache: BTreeMap<String, Vec<String>>,
}

impl<'a> SnippetReader<'a> {
    fn new(root: &'a Path) -> Self {
        Self {
            root,
            cache: BTreeMap::new(),
        }
    }

    fn line(&mut self, rel_path: &str, line_no: usize) -> Option<String> {
        if line_no == 0 {
            return None;
        }
        if !self.cache.contains_key(rel_path) {
            let lines = fs::read_to_string(self.root.join(rel_path))
                .map_or_default(|text| text.lines().map(ToOwned::to_owned).collect());
            self.cache.insert(rel_path.to_owned(), lines);
        }
        self.cache
            .get(rel_path)
            .and_then(|lines| lines.get(line_no - 1))
            .map(|s| s.trim().to_owned())
    }
}

struct EvalIndex<'a> {
    workspace: &'a ResolvedWorkspace,
    module_file: HashMap<&'a str, &'a str>,
    sorted_module_ids: Vec<&'a str>,
    symbol_by_id: HashMap<&'a str, &'a RawSymbol>,
}

impl<'a> EvalIndex<'a> {
    fn new(workspace: &'a ResolvedWorkspace) -> Self {
        let mut module_file = HashMap::with_capacity(workspace.modules.len());
        let mut sorted_module_ids = Vec::with_capacity(workspace.modules.len());
        for m in &workspace.modules {
            module_file.insert(m.module_id.as_str(), m.file_path.as_str());
            sorted_module_ids.push(m.module_id.as_str());
        }
        sorted_module_ids.sort_unstable();

        let mut symbol_by_id = HashMap::with_capacity(workspace.symbols.len());
        for s in &workspace.symbols {
            symbol_by_id.insert(s.id.as_str(), s);
        }

        Self {
            workspace,
            module_file,
            sorted_module_ids,
            symbol_by_id,
        }
    }
}

fn decorator_matches(
    decorator_expr: &str,
    root_name: &str,
    attr_name: Option<&str>,
    resolved_symbol_id: Option<&str>,
    patterns: &[String],
) -> bool {
    let head = decorator_expr.split('(').next().unwrap_or("").trim();
    let short_attr = attr_name.map_or_else(|| root_name.to_owned(), |a| format!("{root_name}.{a}"));
    let candidates = [decorator_expr, head, short_attr.as_str()];

    for pat in patterns {
        if let Some(res_id) = resolved_symbol_id
            && match_symbol(res_id, pat)
        {
            return true;
        }
        if candidates.iter().any(|c| fnmatch_case(c, pat)) {
            return true;
        }
    }
    false
}

fn build_import_hops(snippets: &mut SnippetReader<'_>, path: &[ImportHop<'_>]) -> Vec<WitnessHop> {
    path.iter()
        .enumerate()
        .map(|(idx, &(hf, ht, hfile, hline, hcol))| WitnessHop {
            hop: idx + 1,
            kind: "import".to_owned(),
            from_module: hf.to_owned(),
            to_module: ht.to_owned(),
            file: hfile.to_owned(),
            line: hline,
            col: hcol,
            snippet: snippets.line(hfile, hline),
        })
        .collect()
}

fn eval_forbid_import_path(
    idx: &EvalIndex<'_>,
    snippets: &mut SnippetReader<'_>,
    rule: &RuleSpec,
    cfg: &ForbidImportPathConfig,
) -> Vec<Diagnostic> {
    let mut edges: Vec<(&str, &str, &str, usize, usize)> = idx
        .workspace
        .imports
        .iter()
        .filter(|imp| {
            imp.is_internal
                && (!cfg.ignore_type_checking || !imp.is_type_checking)
                && (!cfg.ignore_lazy || !imp.is_lazy)
        })
        .filter_map(|imp| {
            let file_path = idx.module_file.get(imp.from_module_id.as_str()).copied()?;
            Some((
                imp.from_module_id.as_str(),
                imp.to_module_id.as_str(),
                file_path,
                imp.line,
                imp.col,
            ))
        })
        .collect();
    edges.sort_unstable();

    let mut adj: HashMap<&str, Vec<(&str, &str, usize, usize)>> = HashMap::new();
    for (from_mod, to_mod, file_path, line, col) in edges {
        adj.entry(from_mod)
            .or_default()
            .push((to_mod, file_path, line, col));
    }

    let mut diagnostics = Vec::new();
    for &start_mod in &idx.sorted_module_ids {
        if !match_any(start_mod, &cfg.from_modules, match_module) {
            continue;
        }
        let mut visited = BTreeSet::new();
        visited.insert(start_mod);
        let mut queue: VecDeque<(&str, Vec<ImportHop<'_>>)> = VecDeque::new();
        queue.push_back((start_mod, Vec::new()));
        let mut reported_targets = BTreeSet::new();

        while let Some((cur_mod, path)) = queue.pop_front() {
            if let Some(neighbors) = adj.get(cur_mod) {
                for &(to_mod, file_path, line, col) in neighbors {
                    let mut new_path = path.clone();
                    new_path.push((cur_mod, to_mod, file_path, line, col));
                    if match_any(to_mod, &cfg.to_modules, match_module) {
                        if reported_targets.insert(to_mod) {
                            let first = new_path[0];
                            let hops = build_import_hops(snippets, &new_path);
                            diagnostics.push(Diagnostic {
                                rule_id: rule.id.clone(),
                                severity: rule.severity.clone(),
                                confidence: "high".to_owned(),
                                message: rule.message.clone(),
                                primary_location: Location {
                                    file: first.2.to_owned(),
                                    line: first.3,
                                    col: first.4,
                                    symbol: Some(start_mod.to_owned()),
                                },
                                witness_path: hops,
                                uncertainty: Vec::new(),
                                suggested_fix: rule.suggest.clone(),
                            });
                        }
                        continue;
                    }
                    if visited.insert(to_mod) {
                        queue.push_back((to_mod, new_path));
                    }
                }
            }
        }
    }

    diagnostics
}

fn import_matches_targets(
    to_mod: &str,
    imported_name: Option<&str>,
    target_sym: Option<&str>,
    patterns: &[String],
) -> bool {
    if match_any(to_mod, patterns, match_module) {
        return true;
    }
    if let Some(imp_name) = imported_name
        && imp_name != "*"
        && match_any(&format!("{to_mod}.{imp_name}"), patterns, match_module)
    {
        return true;
    }
    if let Some(t_sym) = target_sym
        && match_any(t_sym, patterns, match_symbol)
    {
        return true;
    }
    false
}

fn import_is_allowed_symbol(
    to_mod: &str,
    imported_name: Option<&str>,
    target_sym: Option<&str>,
    allow_symbols: &[String],
) -> bool {
    if allow_symbols.is_empty() {
        return false;
    }
    let mut sym_candidates = Vec::new();
    if let Some(t_sym) = target_sym {
        sym_candidates.push(t_sym.to_owned());
    }
    if let Some(imp_name) = imported_name
        && imp_name != "*"
    {
        sym_candidates.push(format!("{to_mod}:{imp_name}"));
    }
    if sym_candidates
        .iter()
        .any(|c| match_any(c, allow_symbols, match_symbol))
    {
        return true;
    }

    let mut mod_candidates = vec![to_mod.to_owned()];
    if let Some(imp_name) = imported_name
        && imp_name != "*"
    {
        mod_candidates.push(format!("{to_mod}.{imp_name}"));
    }
    mod_candidates
        .iter()
        .any(|c| match_any(c, allow_symbols, match_module))
}

fn eval_restrict_import(
    idx: &EvalIndex<'_>,
    snippets: &mut SnippetReader<'_>,
    rule: &RuleSpec,
    cfg: &RestrictImportConfig,
) -> Vec<Diagnostic> {
    let mut edges: Vec<(&str, usize, usize, &crate::models::ResolvedImport)> = idx
        .workspace
        .imports
        .iter()
        .filter(|imp| {
            (!cfg.ignore_type_checking || !imp.is_type_checking)
                && (!cfg.ignore_lazy || !imp.is_lazy)
        })
        .filter_map(|imp| {
            let f_path = idx.module_file.get(imp.from_module_id.as_str()).copied()?;
            Some((f_path, imp.line, imp.col, imp))
        })
        .collect();
    edges.sort_by(|a, b| (a.0, a.1, a.2).cmp(&(b.0, b.1, b.2)));

    let mut diagnostics = Vec::new();

    if cfg.mode == "direct" {
        for (f_path, line_no, col_no, imp) in edges {
            let f_mod = imp.from_module_id.as_str();
            if match_any(f_mod, &cfg.allow_in, match_module) {
                continue;
            }
            let t_mod = imp.to_module_id.as_str();
            let i_name = imp.imported_name.as_deref();
            let t_sym = imp.target_symbol_id.as_deref();
            if !import_matches_targets(t_mod, i_name, t_sym, &cfg.targets) {
                continue;
            }
            if import_is_allowed_symbol(t_mod, i_name, t_sym, &cfg.allow_symbols) {
                continue;
            }

            diagnostics.push(Diagnostic {
                rule_id: rule.id.clone(),
                severity: rule.severity.clone(),
                confidence: "high".to_owned(),
                message: rule.message.clone(),
                primary_location: Location {
                    file: f_path.to_owned(),
                    line: line_no,
                    col: col_no,
                    symbol: Some(f_mod.to_owned()),
                },
                witness_path: vec![WitnessHop {
                    hop: 1,
                    kind: "import".to_owned(),
                    from_module: f_mod.to_owned(),
                    to_module: t_mod.to_owned(),
                    file: f_path.to_owned(),
                    line: line_no,
                    col: col_no,
                    snippet: snippets.line(f_path, line_no),
                }],
                uncertainty: Vec::new(),
                suggested_fix: rule.suggest.clone(),
            });
        }
        return diagnostics;
    }

    // Transitive mode: walk internal imports without crossing into `allow_in`.
    let mut adj: HashMap<&str, Vec<(&str, &crate::models::ResolvedImport)>> = HashMap::new();
    for (f_path, _, _, imp) in edges {
        adj.entry(imp.from_module_id.as_str())
            .or_default()
            .push((f_path, imp));
    }

    for &start_mod in &idx.sorted_module_ids {
        if match_any(start_mod, &cfg.allow_in, match_module) {
            continue;
        }
        let mut visited = BTreeSet::new();
        visited.insert(start_mod);
        let mut queue: VecDeque<(&str, Vec<ImportHop<'_>>)> = VecDeque::new();
        queue.push_back((start_mod, Vec::new()));
        let mut reported: BTreeSet<(&str, Option<&str>)> = BTreeSet::new();

        while let Some((cur_mod, path)) = queue.pop_front() {
            if let Some(mod_edges) = adj.get(cur_mod) {
                for &(fpath, imp) in mod_edges {
                    let to_mod = imp.to_module_id.as_str();
                    let imp_name = imp.imported_name.as_deref();
                    let target_sym = imp.target_symbol_id.as_deref();
                    let mut new_path = path.clone();
                    new_path.push((cur_mod, to_mod, fpath, imp.line, imp.col));
                    if import_matches_targets(to_mod, imp_name, target_sym, &cfg.targets) {
                        if import_is_allowed_symbol(
                            to_mod,
                            imp_name,
                            target_sym,
                            &cfg.allow_symbols,
                        ) {
                            continue;
                        }
                        if reported.insert((to_mod, imp_name)) {
                            let first = new_path[0];
                            let hops = build_import_hops(snippets, &new_path);
                            diagnostics.push(Diagnostic {
                                rule_id: rule.id.clone(),
                                severity: rule.severity.clone(),
                                confidence: "high".to_owned(),
                                message: rule.message.clone(),
                                primary_location: Location {
                                    file: first.2.to_owned(),
                                    line: first.3,
                                    col: first.4,
                                    symbol: Some(start_mod.to_owned()),
                                },
                                witness_path: hops,
                                uncertainty: Vec::new(),
                                suggested_fix: rule.suggest.clone(),
                            });
                        }
                        continue;
                    }
                    if imp.is_internal
                        && !match_any(to_mod, &cfg.allow_in, match_module)
                        && visited.insert(to_mod)
                    {
                        queue.push_back((to_mod, new_path));
                    }
                }
            }
        }
    }

    diagnostics
}

fn eval_forbid_usage(
    idx: &EvalIndex<'_>,
    snippets: &mut SnippetReader<'_>,
    rule: &RuleSpec,
    cfg: &ForbidUsageConfig,
) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    let mut seen: BTreeSet<(&str, usize, usize, &str)> = BTreeSet::new();

    if cfg.kinds.iter().any(|k| k == "inherits") {
        let mut inh_rows: Vec<(&str, usize, usize, &str, &crate::models::ResolvedInherit)> = idx
            .workspace
            .inherits
            .iter()
            .filter_map(|inh| {
                let sym = idx.symbol_by_id.get(inh.class_symbol_id.as_str())?;
                let f_path = idx.module_file.get(sym.module_id.as_str()).copied()?;
                Some((f_path, inh.line, inh.col, sym.module_id.as_str(), inh))
            })
            .collect();
        inh_rows.sort_by(|a, b| (a.0, a.1, a.2).cmp(&(b.0, b.1, b.2)));

        for (f_path, line_no, col_no, mod_id, inh) in inh_rows {
            if !cfg.allow_in_modules.is_empty()
                && match_any(mod_id, &cfg.allow_in_modules, match_module)
            {
                continue;
            }
            if !cfg.forbid_in_modules.is_empty()
                && !match_any(mod_id, &cfg.forbid_in_modules, match_module)
            {
                continue;
            }
            let base_sym = inh.base_symbol_id.as_deref();
            let candidate = base_sym.unwrap_or(inh.base_expr.as_str());
            let matched = match_any(candidate, &cfg.target_symbols, match_symbol)
                || (base_sym.is_none()
                    && match_any(&inh.base_expr, &cfg.target_symbols, match_symbol));
            if !matched {
                continue;
            }

            if !seen.insert((f_path, line_no, col_no, candidate)) {
                continue;
            }
            let target_mod = candidate.split(':').next().unwrap_or("").to_owned();
            diagnostics.push(Diagnostic {
                rule_id: rule.id.clone(),
                severity: rule.severity.clone(),
                confidence: "high".to_owned(),
                message: rule.message.clone(),
                primary_location: Location {
                    file: f_path.to_owned(),
                    line: line_no,
                    col: col_no,
                    symbol: Some(inh.class_symbol_id.clone()),
                },
                witness_path: vec![WitnessHop {
                    hop: 1,
                    kind: "inherits".to_owned(),
                    from_module: mod_id.to_owned(),
                    to_module: target_mod,
                    file: f_path.to_owned(),
                    line: line_no,
                    col: col_no,
                    snippet: snippets.line(f_path, line_no),
                }],
                uncertainty: Vec::new(),
                suggested_fix: rule.suggest.clone(),
            });
        }
    }

    let ref_kinds: BTreeSet<&str> = cfg
        .kinds
        .iter()
        .map(String::as_str)
        .filter(|&k| k != "inherits")
        .collect();
    if !ref_kinds.is_empty() {
        let mut ref_rows: Vec<(&str, usize, usize, &crate::models::ResolvedRef)> = idx
            .workspace
            .refs
            .iter()
            .filter(|r| ref_kinds.contains(r.ref_kind.as_str()))
            .filter_map(|r| {
                let f_path = idx.module_file.get(r.from_module_id.as_str()).copied()?;
                Some((f_path, r.line, r.col, r))
            })
            .collect();
        ref_rows.sort_by(|a, b| (a.0, a.1, a.2).cmp(&(b.0, b.1, b.2)));

        for (f_path, line_no, col_no, r) in ref_rows {
            let mod_id = r.from_module_id.as_str();
            if !cfg.allow_in_modules.is_empty()
                && match_any(mod_id, &cfg.allow_in_modules, match_module)
            {
                continue;
            }
            if !cfg.forbid_in_modules.is_empty()
                && !match_any(mod_id, &cfg.forbid_in_modules, match_module)
            {
                continue;
            }
            let to_sym = r.to_symbol_id.as_deref();
            let candidate = to_sym.unwrap_or(r.raw_expr.as_str());
            let matched = match_any(candidate, &cfg.target_symbols, match_symbol)
                || (to_sym.is_none() && match_any(&r.raw_expr, &cfg.target_symbols, match_symbol));
            if !matched {
                continue;
            }
            if !seen.insert((f_path, line_no, col_no, candidate)) {
                continue;
            }
            let target_mod = candidate.split(':').next().unwrap_or("").to_owned();
            diagnostics.push(Diagnostic {
                rule_id: rule.id.clone(),
                severity: rule.severity.clone(),
                confidence: "high".to_owned(),
                message: rule.message.clone(),
                primary_location: Location {
                    file: f_path.to_owned(),
                    line: line_no,
                    col: col_no,
                    symbol: Some(r.from_symbol_id.clone()),
                },
                witness_path: vec![WitnessHop {
                    hop: 1,
                    kind: r.ref_kind.clone(),
                    from_module: mod_id.to_owned(),
                    to_module: target_mod,
                    file: f_path.to_owned(),
                    line: line_no,
                    col: col_no,
                    snippet: snippets.line(f_path, line_no),
                }],
                uncertainty: Vec::new(),
                suggested_fix: rule.suggest.clone(),
            });
        }
    }

    diagnostics
}

fn format_py_repr(val: &Value) -> String {
    match val {
        Value::Null => "None".to_owned(),
        Value::Bool(b) => if *b { "True" } else { "False" }.to_owned(),
        Value::String(s) => format!("'{s}'"),
        other => other.to_string(),
    }
}

fn eval_call_contract(
    idx: &EvalIndex<'_>,
    snippets: &mut SnippetReader<'_>,
    rule: &RuleSpec,
    cfg: &CallContractConfig,
) -> Vec<Diagnostic> {
    let mut rows: Vec<(&str, usize, usize, &crate::models::ResolvedCallSite)> = idx
        .workspace
        .call_sites
        .iter()
        .filter_map(|cs| {
            let f_path = idx.module_file.get(cs.from_module_id.as_str()).copied()?;
            Some((f_path, cs.line, cs.col, cs))
        })
        .collect();
    rows.sort_by(|a, b| (a.0, a.1, a.2).cmp(&(b.0, b.1, b.2)));

    let compiled_regexes: Vec<(&str, Regex)> = cfg
        .forbid_arg_regex
        .iter()
        .filter_map(|(k, pat)| Regex::new(pat).ok().map(|re| (k.as_str(), re)))
        .collect();

    let forbid_kinds: BTreeSet<&str> = cfg.forbid_arg_kinds.iter().map(String::as_str).collect();
    let mut diagnostics = Vec::new();

    for (f_path, line_no, col_no, cs) in rows {
        let mod_id = cs.from_module_id.as_str();
        if !cfg.allow_in_modules.is_empty()
            && match_any(mod_id, &cfg.allow_in_modules, match_module)
        {
            continue;
        }
        if !cfg.forbid_in_modules.is_empty()
            && !match_any(mod_id, &cfg.forbid_in_modules, match_module)
        {
            continue;
        }
        let cand = cs.to_symbol_id.as_deref().unwrap_or(cs.raw_expr.as_str());
        let matched = match_any(cand, &cfg.target_symbols, match_symbol)
            || cfg
                .target_symbols
                .iter()
                .any(|pat| fnmatch_case(&cs.raw_expr, pat));
        if !matched {
            continue;
        }

        let pos_args: Vec<Value> = serde_json::from_str(&cs.pos_args_json).unwrap_or_default();
        let kwargs: BTreeMap<String, Value> =
            serde_json::from_str(&cs.kwargs_json).unwrap_or_default();

        let mut reasons = Vec::new();
        if cfg.forbid_in_async && cs.in_async {
            reasons.push("forbidden inside async function".to_owned());
        }
        if cfg.forbid_in_loop && cs.in_loop {
            reasons.push("forbidden inside loop".to_owned());
        }
        if let Some(min_a) = cfg.min_args
            && cs.arg_count < min_a
        {
            reasons.push(format!("expected >= {min_a} arg(s), got {}", cs.arg_count));
        }
        if let Some(max_a) = cfg.max_args
            && cs.arg_count > max_a
        {
            reasons.push(format!("expected <= {max_a} arg(s), got {}", cs.arg_count));
        }
        for kw in &cfg.require_kwargs {
            if !kwargs.contains_key(kw) {
                reasons.push(format!("missing required kwarg '{kw}='"));
            }
        }
        for kw in &cfg.forbid_kwargs {
            if kwargs.contains_key(kw) {
                reasons.push(format!("forbidden kwarg '{kw}='"));
            }
        }
        for (kw, expected_val) in &cfg.require_kwarg_values {
            let ok = kwargs.get(kw).is_some_and(|entry| {
                entry.get("kind").and_then(Value::as_str) == Some("literal")
                    && entry.get("value") == Some(expected_val)
            });
            if !ok {
                reasons.push(format!("expected {kw}={}", format_py_repr(expected_val)));
            }
        }
        for (kw, bad_val) in &cfg.forbid_kwarg_values {
            let hit = kwargs.get(kw).is_some_and(|entry| {
                entry.get("kind").and_then(Value::as_str) == Some("literal")
                    && entry.get("value") == Some(bad_val)
            });
            if hit {
                reasons.push(format!("forbidden {kw}={}", format_py_repr(bad_val)));
            }
        }
        if !forbid_kinds.is_empty() {
            for entry in pos_args.iter().chain(kwargs.values()) {
                if let Some(k) = entry.get("kind").and_then(Value::as_str)
                    && forbid_kinds.contains(k)
                {
                    reasons.push(format!("forbidden argument kind '{k}'"));
                    break;
                }
            }
        }
        for (key, re) in &compiled_regexes {
            let target_entry = if key.chars().all(|c| c.is_ascii_digit()) {
                key.parse::<usize>().ok().and_then(|idx| pos_args.get(idx))
            } else {
                kwargs.get(*key)
            };
            if let Some(entry) = target_entry {
                let text = if entry.get("kind").and_then(Value::as_str) == Some("literal")
                    && let Some(val) = entry.get("value")
                    && !val.is_null()
                {
                    val_str(val).unwrap_or_default()
                } else {
                    entry
                        .get("expr")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned()
                };
                if re.is_match(&text) {
                    reasons.push(format!("argument '{key}' matched /{}/", re.as_str()));
                }
            }
        }

        if reasons.is_empty() {
            continue;
        }

        let target_mod = cand.split(':').next().unwrap_or("").to_owned();
        diagnostics.push(Diagnostic {
            rule_id: rule.id.clone(),
            severity: rule.severity.clone(),
            confidence: "high".to_owned(),
            message: format!("{} ({})", rule.message, reasons.join("; ")),
            primary_location: Location {
                file: f_path.to_owned(),
                line: line_no,
                col: col_no,
                symbol: Some(cs.from_symbol_id.clone()),
            },
            witness_path: vec![WitnessHop {
                hop: 1,
                kind: "call".to_owned(),
                from_module: mod_id.to_owned(),
                to_module: target_mod,
                file: f_path.to_owned(),
                line: line_no,
                col: col_no,
                snippet: snippets.line(f_path, line_no),
            }],
            uncertainty: Vec::new(),
            suggested_fix: rule.suggest.clone(),
        });
    }

    diagnostics
}

struct ContractSymbolInfo<'a> {
    id: &'a str,
    mod_id: &'a str,
    name: &'a str,
    kind: &'a str,
    file_path: &'a str,
    line_no: usize,
    col_no: usize,
    end_line: usize,
    ret_ann: Option<&'a str>,
}

type DecoratorWithSummary<'a> = (&'a ResolvedDecorator, Value);
type CallRefWithFile<'a> = (&'a ResolvedRef, &'a str);

struct ContractContext<'a> {
    class_children: &'a HashMap<&'a str, Vec<&'a str>>,
    decs_by_sym: &'a HashMap<&'a str, Vec<DecoratorWithSummary<'a>>>,
    direct_bases: &'a HashMap<&'a str, Vec<&'a ResolvedInherit>>,
    params_by_sym: &'a HashMap<&'a str, Vec<&'a ResolvedParameter>>,
    calls_by_sym: &'a HashMap<&'a str, Vec<CallRefWithFile<'a>>>,
    imports_by_mod: &'a HashMap<&'a str, Vec<ModImportEdge<'a>>>,
}

impl<'a> ContractContext<'a> {
    fn all_bases(&self, cls_id: &'a str) -> Vec<&'a ResolvedInherit> {
        let mut visited = BTreeSet::new();
        visited.insert(cls_id);
        let mut queue = VecDeque::new();
        queue.push_back(cls_id);
        let mut collected = Vec::new();
        while let Some(cur) = queue.pop_front() {
            if let Some(bases) = self.direct_bases.get(cur) {
                for &inh in bases {
                    collected.push(inh);
                    if let Some(ref bs) = inh.base_symbol_id
                        && visited.insert(bs.as_str())
                    {
                        queue.push_back(bs.as_str());
                    }
                }
            }
        }
        collected
    }

    fn matches_where(
        &self,
        sym: &ContractSymbolInfo<'a>,
        where_filter: &BTreeMap<String, Vec<String>>,
    ) -> bool {
        if let Some(pats) = where_filter.get("in_modules")
            && !match_any(sym.mod_id, pats, match_module)
        {
            return false;
        }
        if let Some(pats) = where_filter.get("exclude_modules")
            && match_any(sym.mod_id, pats, match_module)
        {
            return false;
        }
        if let Some(kinds) = where_filter.get("symbol_kind")
            && !kinds.iter().any(|k| k == sym.kind)
        {
            return false;
        }
        if let Some(pats) = where_filter.get("name_matches")
            && !pats.iter().any(|p| fnmatch_case(sym.name, p))
        {
            return false;
        }
        if let Some(pats) = where_filter.get("decorated_with") {
            let decs = self.decs_by_sym.get(sym.id);
            let ok = decs.is_some_and(|list| {
                list.iter().any(|(dec, _)| {
                    decorator_matches(
                        &dec.decorator_expr,
                        &dec.root_name,
                        dec.attr_name.as_deref(),
                        dec.resolved_symbol_id.as_deref(),
                        pats,
                    )
                })
            });
            if !ok {
                return false;
            }
        }
        if let Some(pats) = where_filter.get("inherits_from") {
            if sym.kind != "class" {
                return false;
            }
            let bases = self.all_bases(sym.id);
            let ok = bases.iter().any(|inh| {
                inh.base_symbol_id
                    .as_deref()
                    .is_some_and(|bs| match_any(bs, pats, match_symbol))
                    || pats.iter().any(|p| fnmatch_case(&inh.base_expr, p))
            });
            if !ok {
                return false;
            }
        }
        true
    }

    fn check_clause(
        &self,
        snippets: &mut SnippetReader<'_>,
        sym: &ContractSymbolInfo<'a>,
        clause: &str,
        val: &ContractClauseValue,
    ) -> (bool, Vec<WitnessHop>) {
        match (clause, val) {
            ("calls", ContractClauseValue::Patterns(patterns)) => {
                let mut search_syms = vec![sym.id];
                if sym.kind == "class"
                    && let Some(children) = self.class_children.get(sym.id)
                {
                    search_syms.extend(children.iter().copied());
                }
                for s_id in search_syms {
                    if let Some(calls) = self.calls_by_sym.get(s_id) {
                        for &(r, f_path) in calls {
                            let cand = r.to_symbol_id.as_deref().unwrap_or(r.raw_expr.as_str());
                            if match_any(cand, patterns, match_symbol)
                                || patterns.iter().any(|p| fnmatch_case(&r.raw_expr, p))
                            {
                                let hop = WitnessHop {
                                    hop: 1,
                                    kind: "call".to_owned(),
                                    from_module: sym.mod_id.to_owned(),
                                    to_module: cand.split(':').next().unwrap_or("").to_owned(),
                                    file: f_path.to_owned(),
                                    line: r.line,
                                    col: r.col,
                                    snippet: snippets.line(f_path, r.line),
                                };
                                return (true, vec![hop]);
                            }
                        }
                    }
                }
                (false, Vec::new())
            }
            ("imports", ContractClauseValue::Patterns(patterns)) => {
                let mut visited = BTreeSet::new();
                visited.insert(sym.mod_id);
                let mut queue: VecDeque<(&str, Vec<ImportHop<'_>>)> = VecDeque::new();
                queue.push_back((sym.mod_id, Vec::new()));
                while let Some((cur_mod, path)) = queue.pop_front() {
                    if let Some(edges) = self.imports_by_mod.get(cur_mod) {
                        for &(to_mod, is_int, f_path, i_line, i_col) in edges {
                            let mut new_path = path.clone();
                            new_path.push((cur_mod, to_mod, f_path, i_line, i_col));
                            if match_any(to_mod, patterns, match_module) {
                                let hops = build_import_hops(snippets, &new_path);
                                return (true, hops);
                            }
                            if is_int && visited.insert(to_mod) {
                                queue.push_back((to_mod, new_path));
                            }
                        }
                    }
                }
                (false, Vec::new())
            }
            ("has_parameter_annotation", ContractClauseValue::Patterns(patterns)) => {
                if let Some(params) = self.params_by_sym.get(sym.id) {
                    for p in params {
                        if p.annotation_symbol_id
                            .as_deref()
                            .is_some_and(|a| match_any(a, patterns, match_symbol))
                        {
                            return (true, Vec::new());
                        }
                        if let Some(ref expr) = p.annotation_expr {
                            let cleaned = expr.trim_matches(|c| c == '"' || c == '\'');
                            if patterns.iter().any(|pat| fnmatch_case(cleaned, pat))
                                || match_any(cleaned, patterns, match_symbol)
                            {
                                return (true, Vec::new());
                            }
                        }
                    }
                }
                (false, Vec::new())
            }
            ("has_parameter_default_call", ContractClauseValue::Patterns(patterns)) => {
                if let Some(params) = self.params_by_sym.get(sym.id) {
                    for p in params {
                        if p.default_call_symbol_id
                            .as_deref()
                            .is_some_and(|dc| match_any(dc, patterns, match_symbol))
                        {
                            return (true, Vec::new());
                        }
                        if let Some(ref expr) = p.default_expr {
                            let call_head = expr.split('(').next().unwrap_or("").trim();
                            if patterns.iter().any(|pat| fnmatch_case(call_head, pat)) {
                                return (true, Vec::new());
                            }
                        }
                    }
                }
                (false, Vec::new())
            }
            ("has_decorator", ContractClauseValue::Patterns(patterns)) => {
                if let Some(decs) = self.decs_by_sym.get(sym.id) {
                    for (dec, _) in decs {
                        if decorator_matches(
                            &dec.decorator_expr,
                            &dec.root_name,
                            dec.attr_name.as_deref(),
                            dec.resolved_symbol_id.as_deref(),
                            patterns,
                        ) {
                            return (true, Vec::new());
                        }
                    }
                }
                (false, Vec::new())
            }
            ("has_decorator_kwarg", ContractClauseValue::Patterns(patterns)) => {
                if let Some(decs) = self.decs_by_sym.get(sym.id) {
                    for (_, arg_summary) in decs {
                        if let Some(Value::Object(kw_map)) = arg_summary.get("kwargs")
                            && kw_map
                                .keys()
                                .any(|k| patterns.iter().any(|p| fnmatch_case(k, p)))
                        {
                            return (true, Vec::new());
                        }
                    }
                }
                (false, Vec::new())
            }
            ("decorator_kwarg_values", ContractClauseValue::ScalarMap(expected_map)) => {
                if let Some(decs) = self.decs_by_sym.get(sym.id) {
                    for (_, arg_summary) in decs {
                        if let Some(Value::Object(kw_map)) = arg_summary.get("kwargs")
                            && expected_map
                                .iter()
                                .all(|(k, exp_v)| kw_map.get(k) == Some(exp_v))
                        {
                            return (true, Vec::new());
                        }
                    }
                }
                (false, Vec::new())
            }
            ("require_typed_params", ContractClauseValue::Bool(val)) => {
                if !*val {
                    return (false, Vec::new());
                }
                let all_typed = self.params_by_sym.get(sym.id).is_none_or(|params| {
                    params
                        .iter()
                        .filter(|p| {
                            !(sym.kind == "method" && matches!(p.name.as_str(), "self" | "cls"))
                        })
                        .all(|p| p.annotation_expr.is_some())
                });
                (all_typed, Vec::new())
            }
            ("require_return_annotation", ContractClauseValue::Bool(val)) => {
                if !*val {
                    return (false, Vec::new());
                }
                (sym.ret_ann.is_some(), Vec::new())
            }
            ("max_lines", ContractClauseValue::PositiveInt(max_l)) => {
                let len = sym.end_line.saturating_sub(sym.line_no) + 1;
                (len <= *max_l, Vec::new())
            }
            _ => (false, Vec::new()),
        }
    }
}

fn is_disabled_bool_clause(clause: &str, val: &ContractClauseValue) -> bool {
    matches!(
        (clause, val),
        (
            "require_typed_params" | "require_return_annotation",
            ContractClauseValue::Bool(false)
        )
    )
}

fn eval_require_contract(
    idx: &EvalIndex<'_>,
    snippets: &mut SnippetReader<'_>,
    rule: &RuleSpec,
    cfg: &RequireContractConfig,
) -> Vec<Diagnostic> {
    let mut symbols = Vec::with_capacity(idx.workspace.symbols.len());
    let mut class_children: HashMap<&str, Vec<&str>> = HashMap::new();
    for s in &idx.workspace.symbols {
        let Some(&file_path) = idx.module_file.get(s.module_id.as_str()) else {
            continue;
        };
        if let Some(ref pid) = s.parent_symbol_id {
            class_children
                .entry(pid.as_str())
                .or_default()
                .push(s.id.as_str());
        }
        symbols.push(ContractSymbolInfo {
            id: s.id.as_str(),
            mod_id: s.module_id.as_str(),
            name: s.name.as_str(),
            kind: s.kind.as_str(),
            file_path,
            line_no: s.line,
            col_no: s.col,
            end_line: s.end_line,
            ret_ann: s.return_annotation_expr.as_deref(),
        });
    }
    symbols.sort_by(|a, b| {
        (a.file_path, a.line_no, a.col_no).cmp(&(b.file_path, b.line_no, b.col_no))
    });

    let mut decs_by_sym: HashMap<&str, Vec<DecoratorWithSummary<'_>>> = HashMap::new();
    for dec in &idx.workspace.decorators {
        let arg_summary = serde_json::from_str::<Value>(&dec.arg_summary_json)
            .ok()
            .filter(Value::is_object)
            .unwrap_or_else(|| Value::Object(serde_json::Map::new()));
        decs_by_sym
            .entry(dec.target_symbol_id.as_str())
            .or_default()
            .push((dec, arg_summary));
    }

    let mut direct_bases: HashMap<&str, Vec<&ResolvedInherit>> = HashMap::new();
    for inh in &idx.workspace.inherits {
        direct_bases
            .entry(inh.class_symbol_id.as_str())
            .or_default()
            .push(inh);
    }

    let mut params_by_sym: HashMap<&str, Vec<&ResolvedParameter>> = HashMap::new();
    for p in &idx.workspace.parameters {
        params_by_sym
            .entry(p.symbol_id.as_str())
            .or_default()
            .push(p);
    }

    let mut calls_by_sym: HashMap<&str, Vec<CallRefWithFile<'_>>> = HashMap::new();
    for r in &idx.workspace.refs {
        if r.ref_kind != "call" {
            continue;
        }
        let Some(&file_path) = idx.module_file.get(r.from_module_id.as_str()) else {
            continue;
        };
        calls_by_sym
            .entry(r.from_symbol_id.as_str())
            .or_default()
            .push((r, file_path));
    }

    let mut imports_by_mod: HashMap<&str, Vec<ModImportEdge<'_>>> = HashMap::new();
    for imp in &idx.workspace.imports {
        if (cfg.ignore_type_checking && imp.is_type_checking) || (cfg.ignore_lazy && imp.is_lazy) {
            continue;
        }
        let Some(&file_path) = idx.module_file.get(imp.from_module_id.as_str()) else {
            continue;
        };
        imports_by_mod
            .entry(imp.from_module_id.as_str())
            .or_default()
            .push((
                imp.to_module_id.as_str(),
                imp.is_internal,
                file_path,
                imp.line,
                imp.col,
            ));
    }

    let ctx = ContractContext {
        class_children: &class_children,
        decs_by_sym: &decs_by_sym,
        direct_bases: &direct_bases,
        params_by_sym: &params_by_sym,
        calls_by_sym: &calls_by_sym,
        imports_by_mod: &imports_by_mod,
    };

    let mut diagnostics = Vec::new();
    for sym in &symbols {
        if !ctx.matches_where(sym, &cfg.where_filter) {
            continue;
        }
        let mut failed_reasons = Vec::new();
        let mut witness = Vec::new();

        let active_any: Vec<(&String, &ContractClauseValue)> = cfg
            .require_any
            .iter()
            .filter(|(c, v)| !is_disabled_bool_clause(c, v))
            .collect();
        if !active_any.is_empty() {
            let any_ok = active_any
                .iter()
                .any(|(clause, val)| ctx.check_clause(snippets, sym, clause, val).0);
            if !any_ok {
                let parts: Vec<String> =
                    active_any.iter().map(|(k, _)| format!("{k}=...")).collect();
                failed_reasons.push(format!("missing required any-of: {}", parts.join(", ")));
            }
        }
        for (clause, val) in &cfg.require_all {
            if is_disabled_bool_clause(clause, val) {
                continue;
            }
            if !ctx.check_clause(snippets, sym, clause, val).0 {
                failed_reasons.push(format!("missing required {clause}"));
            }
        }
        for (clause, val) in &cfg.forbid {
            if is_disabled_bool_clause(clause, val) {
                continue;
            }
            let (matched, hops) = ctx.check_clause(snippets, sym, clause, val);
            if matched {
                failed_reasons.push(format!("violated forbidden {clause}"));
                if witness.is_empty() && !hops.is_empty() {
                    witness = hops;
                }
            }
        }

        if !failed_reasons.is_empty() {
            diagnostics.push(Diagnostic {
                rule_id: rule.id.clone(),
                severity: rule.severity.clone(),
                confidence: "high".to_owned(),
                message: format!("{} ({})", rule.message, failed_reasons.join("; ")),
                primary_location: Location {
                    file: sym.file_path.to_owned(),
                    line: sym.line_no,
                    col: sym.col_no,
                    symbol: Some(sym.id.to_owned()),
                },
                witness_path: witness,
                uncertainty: Vec::new(),
                suggested_fix: rule.suggest.clone(),
            });
        }
    }

    diagnostics
}

fn eval_dead_symbols_in_memory<'a>(
    idx: &EvalIndex<'a>,
    entrypoints: &EntrypointMap,
    rule: &RuleSpec,
    cfg: &DeadSymbolsConfig,
) -> Vec<Diagnostic> {
    let min_conf_rank = confidence_rank(&cfg.min_confidence);

    let mod_explicit_all: HashMap<&str, bool> = idx
        .workspace
        .modules
        .iter()
        .map(|m| (m.module_id.as_str(), m.has_explicit_all))
        .collect();

    let mut ordered_syms: Vec<(&str, &RawSymbol)> = idx
        .workspace
        .symbols
        .iter()
        .filter_map(|s| {
            let f_path = idx.module_file.get(s.module_id.as_str()).copied()?;
            Some((f_path, s))
        })
        .collect();
    ordered_syms.sort_by(|a, b| (a.0, a.1.line, a.1.col).cmp(&(b.0, b.1.line, b.1.col)));

    let mut decs_by_sym: HashMap<&str, Vec<&ResolvedDecorator>> = HashMap::new();
    for dec in &idx.workspace.decorators {
        decs_by_sym
            .entry(dec.target_symbol_id.as_str())
            .or_default()
            .push(dec);
    }

    let mut roots: BTreeSet<&str> = BTreeSet::new();
    let ep_pack_set: BTreeSet<&str> = cfg.entrypoint_packs.iter().map(String::as_str).collect();
    for (ep_sym, pack_str) in entrypoints.keys() {
        if ep_pack_set.is_empty()
            || ep_pack_set.contains(pack_str.as_str())
            || !BUILTIN_PACKS.contains(&pack_str.as_str())
        {
            roots.insert(ep_sym.as_str());
        }
    }

    let ep_mods = cfg
        .entrypoints
        .get("modules")
        .map_or(&[][..], Vec::as_slice);
    let ep_syms = cfg
        .entrypoints
        .get("symbols")
        .map_or(&[][..], Vec::as_slice);
    let ep_decs = cfg
        .entrypoints
        .get("decorators")
        .map_or(&[][..], Vec::as_slice);

    for &(_, sym) in &ordered_syms {
        let sid = sym.id.as_str();
        let mid = sym.module_id.as_str();
        if !ep_mods.is_empty() && match_any(mid, ep_mods, match_module) {
            roots.insert(sid);
        }
        if !ep_syms.is_empty() && match_any(sid, ep_syms, match_symbol) {
            roots.insert(sid);
        }
        if !ep_decs.is_empty()
            && decs_by_sym.get(sid).is_some_and(|decs| {
                decs.iter().any(|dec| {
                    decorator_matches(
                        &dec.decorator_expr,
                        &dec.root_name,
                        dec.attr_name.as_deref(),
                        dec.resolved_symbol_id.as_deref(),
                        ep_decs,
                    )
                })
            })
        {
            roots.insert(sid);
        }
        if cfg.ignore_public_all_exports
            && mod_explicit_all.get(mid).copied().unwrap_or(false)
            && sym.is_exported
        {
            roots.insert(sid);
        }
    }

    let mut adj: HashMap<&str, BTreeSet<&str>> = HashMap::new();
    let add_edge = |adj: &mut HashMap<&'a str, BTreeSet<&'a str>>,
                    src: Option<&'a str>,
                    dst: Option<&'a str>| {
        if let (Some(s), Some(d)) = (src, dst)
            && idx.symbol_by_id.contains_key(d)
        {
            adj.entry(s).or_default().insert(d);
        }
    };

    for r in &idx.workspace.refs {
        if let Some(tsym) = r.to_symbol_id.as_deref() {
            add_edge(&mut adj, Some(r.from_symbol_id.as_str()), Some(tsym));
            add_edge(&mut adj, Some(r.from_module_id.as_str()), Some(tsym));
        }
    }
    for inh in &idx.workspace.inherits {
        add_edge(
            &mut adj,
            Some(inh.class_symbol_id.as_str()),
            inh.base_symbol_id.as_deref(),
        );
    }
    for imp in &idx.workspace.imports {
        if imp.target_symbol_id.is_some() {
            let src = imp
                .in_symbol_id
                .as_deref()
                .unwrap_or(imp.from_module_id.as_str());
            add_edge(&mut adj, Some(src), imp.target_symbol_id.as_deref());
        }
    }
    for rx in &idx.workspace.reexports {
        add_edge(
            &mut adj,
            Some(rx.exporting_module_id.as_str()),
            Some(rx.target_symbol_id.as_str()),
        );
    }
    for (&target_id, decs) in &decs_by_sym {
        for dec in decs {
            add_edge(&mut adj, Some(target_id), dec.resolved_symbol_id.as_deref());
        }
    }
    for p in &idx.workspace.parameters {
        add_edge(
            &mut adj,
            Some(p.symbol_id.as_str()),
            p.annotation_symbol_id.as_deref(),
        );
        add_edge(
            &mut adj,
            Some(p.symbol_id.as_str()),
            p.default_call_symbol_id.as_deref(),
        );
    }
    for sym in &idx.workspace.symbols {
        if sym.kind == "method"
            && let Some(ref parent_id) = sym.parent_symbol_id
        {
            add_edge(&mut adj, Some(sym.id.as_str()), Some(parent_id.as_str()));
            if sym.name.starts_with("__") && sym.name.ends_with("__") {
                add_edge(&mut adj, Some(parent_id.as_str()), Some(sym.id.as_str()));
            }
        }
    }

    let mut reachable: BTreeSet<&str> = BTreeSet::new();
    let mut queue: VecDeque<&str> = roots.into_iter().collect();
    while let Some(cur) = queue.pop_front() {
        if !reachable.insert(cur) {
            continue;
        }
        if let Some(nexts) = adj.get(cur) {
            for &nxt in nexts {
                if !reachable.contains(nxt) {
                    queue.push_back(nxt);
                }
            }
        }
    }

    let mut escapes_by_mod: HashMap<&str, Vec<UncertaintyNote>> = HashMap::new();
    for d in &idx.workspace.dynamic_escapes {
        let Some(&dfile) = idx.module_file.get(d.module_id.as_str()) else {
            continue;
        };
        let detail = match &d.target_hint {
            Some(h) => format!("Dynamic {} ({h})", d.kind),
            None => format!("Dynamic {}", d.kind),
        };
        let note = UncertaintyNote {
            kind: d.kind.clone(),
            file: dfile.to_owned(),
            line: d.line,
            col: d.col,
            detail,
        };
        escapes_by_mod
            .entry(d.module_id.as_str())
            .or_default()
            .push(note.clone());
        if d.kind == "wildcard_import"
            && let Some(ref hint) = d.target_hint
        {
            escapes_by_mod.entry(hint.as_str()).or_default().push(note);
        }
    }

    let include_kinds: BTreeSet<&str> = cfg.include_kinds.iter().map(String::as_str).collect();
    let mut diagnostics = Vec::new();
    for (fpath, sym) in ordered_syms {
        if !cfg.in_modules.is_empty()
            && !match_any(sym.module_id.as_str(), &cfg.in_modules, match_module)
        {
            continue;
        }
        if !cfg.exclude_modules.is_empty()
            && match_any(sym.module_id.as_str(), &cfg.exclude_modules, match_module)
        {
            continue;
        }
        if !include_kinds.contains(sym.kind.as_str()) {
            continue;
        }
        if cfg.ignore_dunder
            && sym.name.starts_with("__")
            && sym.name.ends_with("__")
            && sym.name.len() > 4
        {
            continue;
        }
        let sid = sym.id.as_str();
        if let Some((base_sid, _)) = sid.split_once('#')
            && reachable.contains(base_sid)
        {
            continue;
        }
        if reachable.contains(sid) {
            continue;
        }

        let notes = if cfg.downgrade_on_dynamic_escapes {
            escapes_by_mod
                .get(sym.module_id.as_str())
                .cloned()
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let confidence = if notes.is_empty() { "high" } else { "medium" };
        if confidence_rank(confidence) < min_conf_rank {
            continue;
        }

        diagnostics.push(Diagnostic {
            rule_id: rule.id.clone(),
            severity: rule.severity.clone(),
            confidence: confidence.to_owned(),
            message: format!("{} ({sid})", rule.message),
            primary_location: Location {
                file: fpath.to_owned(),
                line: sym.line,
                col: sym.col,
                symbol: Some(sym.id.clone()),
            },
            witness_path: Vec::new(),
            uncertainty: notes,
            suggested_fix: rule.suggest.clone(),
        });
    }

    diagnostics
}

/// Compute the minimum heavy workspace slices required to evaluate a single rule.
pub fn required_slices_for_rule(rule: &RuleSpec) -> WorkspaceSlices {
    if rule.query.is_some() {
        return WorkspaceSlices::ALL;
    }
    match rule.config.as_ref() {
        Some(PresetConfig::ForbidImportPath(_) | PresetConfig::RestrictImport(_)) => {
            WorkspaceSlices::NONE
        }
        Some(PresetConfig::ForbidUsage(cfg)) => WorkspaceSlices {
            refs: cfg.kinds.iter().any(|k| k != "inherits"),
            parameters: false,
            call_sites: false,
        },
        Some(PresetConfig::CallContract(_)) => WorkspaceSlices {
            refs: false,
            parameters: false,
            call_sites: true,
        },
        Some(PresetConfig::RequireContract(_)) => WorkspaceSlices {
            refs: true,
            parameters: true,
            call_sites: false,
        },
        Some(PresetConfig::DeadSymbols(cfg)) => WorkspaceSlices {
            refs: true,
            parameters: true,
            call_sites: cfg.entrypoint_packs.iter().any(|p| p == "fastapi"),
        },
        None => WorkspaceSlices::ALL,
    }
}

/// Compute the union of heavy workspace slices required to evaluate all `rules`.
pub fn required_workspace_slices(rules: &[RuleSpec]) -> WorkspaceSlices {
    rules.iter().fold(WorkspaceSlices::NONE, |acc, r| {
        acc.union(required_slices_for_rule(r))
    })
}

fn eval_dead_symbols(
    store: &mut FactStore,
    root: &Path,
    rule: &RuleSpec,
    cfg: &DeadSymbolsConfig,
) -> Result<Vec<Diagnostic>, PywardError> {
    if !cfg.entrypoint_packs.is_empty() {
        let known_requested: Vec<String> = cfg
            .entrypoint_packs
            .iter()
            .filter(|p| BUILTIN_PACKS.contains(&p.as_str()))
            .cloned()
            .collect();
        if !known_requested.is_empty() {
            populate_entrypoints(store, root, Some(&known_requested))?;
        }
    }

    let needed = required_slices_for_rule(rule);
    let _ = store.workspace_or_load_slices(needed)?;
    let workspace = store.workspace().ok_or_else(|| {
        PywardError::SqlQuery("Workspace not indexed; call FactStore::index first.".to_owned())
    })?;
    let idx = EvalIndex::new(workspace);
    Ok(eval_dead_symbols_in_memory(
        &idx,
        store.entrypoints(),
        rule,
        cfg,
    ))
}

fn eval_sql_query(store: &mut FactStore, rule: &RuleSpec) -> Result<Vec<Diagnostic>, PywardError> {
    let Some(sql) = rule.query.as_deref() else {
        return Err(PywardError::RuleValidation(format!(
            "Rule '{}' has neither preset nor query.",
            rule.id
        )));
    };
    store.ensure_sqlite_materialized()?;
    let (columns, rows) = store.query(sql)?;
    let col_idx: HashMap<String, usize> = columns
        .iter()
        .enumerate()
        .map(|(idx, c)| (c.to_lowercase(), idx))
        .collect();

    let get_cell = |row: &[Value], names: &[&str]| -> Option<Value> {
        for name in names {
            if let Some(&idx) = col_idx.get(*name)
                && let Some(val) = row.get(idx)
                && !val.is_null()
            {
                return Some(val.clone());
            }
        }
        None
    };

    let mut diagnostics = Vec::with_capacity(rows.len());
    for row in rows {
        let file_path = get_cell(&row, &["file_path", "file"])
            .and_then(|v| val_str(&v))
            .unwrap_or_else(|| "<unknown>".to_owned());
        let line_no = get_cell(&row, &["line"]).map_or(1, |v| val_usize(&v, 1));
        let col_no = get_cell(&row, &["col"]).map_or(1, |v| val_usize(&v, 1));
        let symbol =
            get_cell(&row, &["primary_symbol_id", "symbol_id", "symbol"]).and_then(|v| val_str(&v));
        let msg = get_cell(&row, &["message"])
            .and_then(|v| val_str(&v))
            .unwrap_or_else(|| rule.message.clone());
        let hint = get_cell(&row, &["hint", "suggested_fix"])
            .and_then(|v| val_str(&v))
            .or_else(|| rule.suggest.clone());
        let conf = get_cell(&row, &["confidence"])
            .and_then(|v| val_str(&v))
            .unwrap_or_else(|| "high".to_owned());

        diagnostics.push(Diagnostic {
            rule_id: rule.id.clone(),
            severity: rule.severity.clone(),
            confidence: conf,
            message: msg,
            primary_location: Location {
                file: file_path,
                line: line_no,
                col: col_no,
                symbol,
            },
            witness_path: Vec::new(),
            uncertainty: Vec::new(),
            suggested_fix: hint,
        });
    }
    Ok(diagnostics)
}

fn evaluate_rule_with_snippets(
    store: &mut FactStore,
    root: &Path,
    snippets: &mut SnippetReader<'_>,
    rule: &RuleSpec,
) -> Result<Vec<Diagnostic>, PywardError> {
    let diags = if rule.query.is_some() {
        eval_sql_query(store, rule)?
    } else if let Some(ref cfg) = rule.config {
        match cfg {
            PresetConfig::DeadSymbols(c) => eval_dead_symbols(store, root, rule, c)?,
            other => {
                let needed = required_slices_for_rule(rule);
                let workspace = store.workspace_or_load_slices(needed)?;
                let idx = EvalIndex::new(workspace);
                match other {
                    PresetConfig::ForbidImportPath(c) => {
                        eval_forbid_import_path(&idx, snippets, rule, c)
                    }
                    PresetConfig::RestrictImport(c) => {
                        eval_restrict_import(&idx, snippets, rule, c)
                    }
                    PresetConfig::ForbidUsage(c) => eval_forbid_usage(&idx, snippets, rule, c),
                    PresetConfig::CallContract(c) => eval_call_contract(&idx, snippets, rule, c),
                    PresetConfig::RequireContract(c) => {
                        eval_require_contract(&idx, snippets, rule, c)
                    }
                    PresetConfig::DeadSymbols(_) => Vec::new(),
                }
            }
        }
    } else {
        return Err(PywardError::RuleValidation(format!(
            "Unsupported rule preset: {:?}",
            rule.preset
        )));
    };

    Ok(apply_suppressions(root, std::slice::from_ref(rule), diags))
}

/// Evaluate a single `RuleSpec` against an indexed `FactStore`.
pub fn evaluate_rule(
    store: &mut FactStore,
    root: &Path,
    rule: &RuleSpec,
) -> Result<Vec<Diagnostic>, PywardError> {
    let mut snippets = SnippetReader::new(root);
    evaluate_rule_with_snippets(store, root, &mut snippets, rule)
}

/// Evaluate all `rules` and return deterministically sorted diagnostics.
pub fn evaluate_rules(
    store: &mut FactStore,
    root: &Path,
    rules: &[RuleSpec],
) -> Result<Vec<Diagnostic>, PywardError> {
    if rules.is_empty() {
        return Ok(Vec::new());
    }
    let needed = required_workspace_slices(rules);
    if needed != WorkspaceSlices::NONE && rules.iter().any(|r| r.query.is_none()) {
        let _ = store.workspace_or_load_slices(needed)?;
    }
    let mut snippets = SnippetReader::new(root);
    let mut all_diags = Vec::new();
    for rule in rules {
        all_diags.extend(evaluate_rule_with_snippets(
            store,
            root,
            &mut snippets,
            rule,
        )?);
    }
    all_diags.sort_by(|a, b| {
        (
            &a.primary_location.file,
            a.primary_location.line,
            a.primary_location.col,
            &a.rule_id,
        )
            .cmp(&(
                &b.primary_location.file,
                b.primary_location.line,
                b.primary_location.col,
                &b.rule_id,
            ))
    });
    Ok(all_diags)
}
