use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::fs;
use std::path::Path;

use regex::Regex;
use serde_json::Value;

use crate::diagnostics::{Diagnostic, Location, UncertaintyNote, WitnessHop};
use crate::entrypoints::{BUILTIN_PACKS, populate_entrypoints};
use crate::error::PywardError;
use crate::globmatch::{fnmatch_case, match_any, match_module, match_symbol};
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

fn val_bool(v: &Value) -> bool {
    match v {
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_i64().is_some_and(|i| i != 0),
        _ => false,
    }
}

type ImportHop = (String, String, String, usize, usize);
type ImportPath = Vec<ImportHop>;
type ModImportEdge = (String, bool, String, usize, usize);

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

fn build_import_hops(
    snippets: &mut SnippetReader<'_>,
    path: &[(String, String, String, usize, usize)],
) -> Vec<WitnessHop> {
    path.iter()
        .enumerate()
        .map(|(idx, (hf, ht, hfile, hline, hcol))| WitnessHop {
            hop: idx + 1,
            kind: "import".to_owned(),
            from_module: hf.clone(),
            to_module: ht.clone(),
            file: hfile.clone(),
            line: *hline,
            col: *hcol,
            snippet: snippets.line(hfile, *hline),
        })
        .collect()
}

fn eval_forbid_import_path(
    store: &FactStore,
    snippets: &mut SnippetReader<'_>,
    rule: &RuleSpec,
    cfg: &ForbidImportPathConfig,
) -> Result<Vec<Diagnostic>, PywardError> {
    let (_, mod_rows) = store.query("SELECT id, file_path FROM modules ORDER BY id;")?;
    let all_modules: Vec<String> = mod_rows.iter().filter_map(|r| val_str(&r[0])).collect();

    let mut where_clauses = vec!["i.is_internal = 1"];
    if cfg.ignore_type_checking {
        where_clauses.push("i.is_type_checking = 0");
    }
    if cfg.ignore_lazy {
        where_clauses.push("i.is_lazy = 0");
    }

    let sql = format!(
        "SELECT i.from_module_id, i.to_module_id, m.file_path, i.line, i.col \
         FROM imports i \
         JOIN modules m ON m.id = i.from_module_id \
         WHERE {} \
         ORDER BY i.from_module_id, i.to_module_id, i.line, i.col;",
        where_clauses.join(" AND ")
    );
    let (_, edge_rows) = store.query(&sql)?;

    let mut adj: HashMap<String, Vec<(String, String, usize, usize)>> = HashMap::new();
    for r in edge_rows {
        let from_mod = val_str(&r[0]).unwrap_or_default();
        let to_mod = val_str(&r[1]).unwrap_or_default();
        let file_path = val_str(&r[2]).unwrap_or_default();
        let line = val_usize(&r[3], 1);
        let col = val_usize(&r[4], 1);
        adj.entry(from_mod)
            .or_default()
            .push((to_mod, file_path, line, col));
    }

    let mut diagnostics = Vec::new();
    let start_modules: Vec<String> = all_modules
        .into_iter()
        .filter(|m| match_any(m, &cfg.from_modules, match_module))
        .collect();

    for start_mod in start_modules {
        let mut visited = BTreeSet::new();
        visited.insert(start_mod.clone());
        let mut queue: VecDeque<(String, ImportPath)> = VecDeque::new();
        queue.push_back((start_mod.clone(), Vec::new()));
        let mut reported_targets = BTreeSet::new();

        while let Some((cur_mod, path)) = queue.pop_front() {
            if let Some(neighbors) = adj.get(&cur_mod) {
                for (to_mod, file_path, line, col) in neighbors {
                    let mut new_path = path.clone();
                    new_path.push((
                        cur_mod.clone(),
                        to_mod.clone(),
                        file_path.clone(),
                        *line,
                        *col,
                    ));
                    if match_any(to_mod, &cfg.to_modules, match_module) {
                        if reported_targets.insert(to_mod.clone()) {
                            let first = &new_path[0];
                            let hops = build_import_hops(snippets, &new_path);
                            diagnostics.push(Diagnostic {
                                rule_id: rule.id.clone(),
                                severity: rule.severity.clone(),
                                confidence: "high".to_owned(),
                                message: rule.message.clone(),
                                primary_location: Location {
                                    file: first.2.clone(),
                                    line: first.3,
                                    col: first.4,
                                    symbol: Some(start_mod.clone()),
                                },
                                witness_path: hops,
                                uncertainty: Vec::new(),
                                suggested_fix: rule.suggest.clone(),
                            });
                        }
                        continue;
                    }
                    if visited.insert(to_mod.clone()) {
                        queue.push_back((to_mod.clone(), new_path));
                    }
                }
            }
        }
    }

    Ok(diagnostics)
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
    store: &FactStore,
    snippets: &mut SnippetReader<'_>,
    rule: &RuleSpec,
    cfg: &RestrictImportConfig,
) -> Result<Vec<Diagnostic>, PywardError> {
    let mut where_clauses = Vec::new();
    if cfg.ignore_type_checking {
        where_clauses.push("i.is_type_checking = 0");
    }
    if cfg.ignore_lazy {
        where_clauses.push("i.is_lazy = 0");
    }
    let where_sql = if where_clauses.is_empty() {
        String::new()
    } else {
        format!("WHERE {}", where_clauses.join(" AND "))
    };

    let sql = format!(
        "SELECT i.from_module_id, i.to_module_id, i.imported_name, i.target_symbol_id, \
                i.is_internal, m.file_path, i.line, i.col \
         FROM imports i \
         JOIN modules m ON m.id = i.from_module_id \
         {where_sql} \
         ORDER BY m.file_path, i.line, i.col;"
    );
    let (_, edge_rows) = store.query(&sql)?;
    let mut diagnostics = Vec::new();

    if cfg.mode == "direct" {
        for r in edge_rows {
            let f_mod = val_str(&r[0]).unwrap_or_default();
            if match_any(&f_mod, &cfg.allow_in, match_module) {
                continue;
            }
            let t_mod = val_str(&r[1]).unwrap_or_default();
            let i_name = val_str(&r[2]);
            let t_sym = val_str(&r[3]);
            if !import_matches_targets(&t_mod, i_name.as_deref(), t_sym.as_deref(), &cfg.targets) {
                continue;
            }
            if import_is_allowed_symbol(
                &t_mod,
                i_name.as_deref(),
                t_sym.as_deref(),
                &cfg.allow_symbols,
            ) {
                continue;
            }

            let f_path = val_str(&r[5]).unwrap_or_default();
            let line_no = val_usize(&r[6], 1);
            let col_no = val_usize(&r[7], 1);
            diagnostics.push(Diagnostic {
                rule_id: rule.id.clone(),
                severity: rule.severity.clone(),
                confidence: "high".to_owned(),
                message: rule.message.clone(),
                primary_location: Location {
                    file: f_path.clone(),
                    line: line_no,
                    col: col_no,
                    symbol: Some(f_mod.clone()),
                },
                witness_path: vec![WitnessHop {
                    hop: 1,
                    kind: "import".to_owned(),
                    from_module: f_mod,
                    to_module: t_mod,
                    file: f_path.clone(),
                    line: line_no,
                    col: col_no,
                    snippet: snippets.line(&f_path, line_no),
                }],
                uncertainty: Vec::new(),
                suggested_fix: rule.suggest.clone(),
            });
        }
        return Ok(diagnostics);
    }

    // Transitive mode: walk internal imports without crossing into `allow_in`.
    let (_, mod_rows) = store.query("SELECT id FROM modules ORDER BY id;")?;
    let all_modules: Vec<String> = mod_rows.iter().filter_map(|r| val_str(&r[0])).collect();

    #[expect(
        clippy::type_complexity,
        reason = "adjacency edge tuple avoids a single-use helper struct"
    )]
    let mut adj: HashMap<
        String,
        Vec<(
            String,
            Option<String>,
            Option<String>,
            bool,
            String,
            usize,
            usize,
        )>,
    > = HashMap::new();
    for r in edge_rows {
        let from_mod = val_str(&r[0]).unwrap_or_default();
        adj.entry(from_mod).or_default().push((
            val_str(&r[1]).unwrap_or_default(),
            val_str(&r[2]),
            val_str(&r[3]),
            val_bool(&r[4]),
            val_str(&r[5]).unwrap_or_default(),
            val_usize(&r[6], 1),
            val_usize(&r[7], 1),
        ));
    }

    for start_mod in all_modules {
        if match_any(&start_mod, &cfg.allow_in, match_module) {
            continue;
        }
        let mut visited = BTreeSet::new();
        visited.insert(start_mod.clone());
        let mut queue: VecDeque<(String, ImportPath)> = VecDeque::new();
        queue.push_back((start_mod.clone(), Vec::new()));
        let mut reported: BTreeSet<(String, Option<String>)> = BTreeSet::new();

        while let Some((cur_mod, path)) = queue.pop_front() {
            if let Some(edges) = adj.get(&cur_mod) {
                for (to_mod, imp_name, target_sym, is_int, fpath, line, col) in edges {
                    let mut new_path = path.clone();
                    new_path.push((cur_mod.clone(), to_mod.clone(), fpath.clone(), *line, *col));
                    if import_matches_targets(
                        to_mod,
                        imp_name.as_deref(),
                        target_sym.as_deref(),
                        &cfg.targets,
                    ) {
                        if import_is_allowed_symbol(
                            to_mod,
                            imp_name.as_deref(),
                            target_sym.as_deref(),
                            &cfg.allow_symbols,
                        ) {
                            continue;
                        }
                        if reported.insert((to_mod.clone(), imp_name.clone())) {
                            let first = &new_path[0];
                            let hops = build_import_hops(snippets, &new_path);
                            diagnostics.push(Diagnostic {
                                rule_id: rule.id.clone(),
                                severity: rule.severity.clone(),
                                confidence: "high".to_owned(),
                                message: rule.message.clone(),
                                primary_location: Location {
                                    file: first.2.clone(),
                                    line: first.3,
                                    col: first.4,
                                    symbol: Some(start_mod.clone()),
                                },
                                witness_path: hops,
                                uncertainty: Vec::new(),
                                suggested_fix: rule.suggest.clone(),
                            });
                        }
                        continue;
                    }
                    if *is_int
                        && !match_any(to_mod, &cfg.allow_in, match_module)
                        && visited.insert(to_mod.clone())
                    {
                        queue.push_back((to_mod.clone(), new_path));
                    }
                }
            }
        }
    }

    Ok(diagnostics)
}

fn eval_forbid_usage(
    store: &FactStore,
    snippets: &mut SnippetReader<'_>,
    rule: &RuleSpec,
    cfg: &ForbidUsageConfig,
) -> Result<Vec<Diagnostic>, PywardError> {
    let mut diagnostics = Vec::new();
    let mut seen: BTreeSet<(String, usize, usize, String)> = BTreeSet::new();

    if cfg.kinds.iter().any(|k| k == "inherits") {
        let (_, inh_rows) = store.query(
            "SELECT s.module_id, inh.class_symbol_id, inh.base_symbol_id, inh.base_expr, \
                    m.file_path, inh.line, inh.col \
             FROM inherits inh \
             JOIN symbols s ON s.id = inh.class_symbol_id \
             JOIN modules m ON m.id = s.module_id \
             ORDER BY m.file_path, inh.line, inh.col;",
        )?;
        for r in inh_rows {
            let mod_id = val_str(&r[0]).unwrap_or_default();
            if !cfg.allow_in_modules.is_empty()
                && match_any(&mod_id, &cfg.allow_in_modules, match_module)
            {
                continue;
            }
            if !cfg.forbid_in_modules.is_empty()
                && !match_any(&mod_id, &cfg.forbid_in_modules, match_module)
            {
                continue;
            }
            let cls_sym = val_str(&r[1]).unwrap_or_default();
            let base_sym = val_str(&r[2]);
            let base_expr = val_str(&r[3]).unwrap_or_default();
            let candidate = base_sym.as_deref().unwrap_or(&base_expr);
            let matched = match_any(candidate, &cfg.target_symbols, match_symbol)
                || (base_sym.is_none() && match_any(&base_expr, &cfg.target_symbols, match_symbol));
            if !matched {
                continue;
            }

            let f_path = val_str(&r[4]).unwrap_or_default();
            let line_no = val_usize(&r[5], 1);
            let col_no = val_usize(&r[6], 1);
            if !seen.insert((f_path.clone(), line_no, col_no, candidate.to_owned())) {
                continue;
            }
            let target_mod = candidate.split(':').next().unwrap_or("").to_owned();
            diagnostics.push(Diagnostic {
                rule_id: rule.id.clone(),
                severity: rule.severity.clone(),
                confidence: "high".to_owned(),
                message: rule.message.clone(),
                primary_location: Location {
                    file: f_path.clone(),
                    line: line_no,
                    col: col_no,
                    symbol: Some(cls_sym),
                },
                witness_path: vec![WitnessHop {
                    hop: 1,
                    kind: "inherits".to_owned(),
                    from_module: mod_id,
                    to_module: target_mod,
                    file: f_path.clone(),
                    line: line_no,
                    col: col_no,
                    snippet: snippets.line(&f_path, line_no),
                }],
                uncertainty: Vec::new(),
                suggested_fix: rule.suggest.clone(),
            });
        }
    }

    let ref_kinds: Vec<&str> = cfg
        .kinds
        .iter()
        .map(String::as_str)
        .filter(|&k| k != "inherits")
        .collect();
    if !ref_kinds.is_empty() {
        let placeholders = ref_kinds
            .iter()
            .map(|k| format!("'{k}'"))
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            "SELECT r.from_module_id, r.from_symbol_id, r.to_symbol_id, r.raw_expr, \
                    r.ref_kind, m.file_path, r.line, r.col \
             FROM refs r \
             JOIN modules m ON m.id = r.from_module_id \
             WHERE r.ref_kind IN ({placeholders}) \
             ORDER BY m.file_path, r.line, r.col;"
        );
        let (_, rows) = store.query(&sql)?;
        for r in rows {
            let mod_id = val_str(&r[0]).unwrap_or_default();
            if !cfg.allow_in_modules.is_empty()
                && match_any(&mod_id, &cfg.allow_in_modules, match_module)
            {
                continue;
            }
            if !cfg.forbid_in_modules.is_empty()
                && !match_any(&mod_id, &cfg.forbid_in_modules, match_module)
            {
                continue;
            }
            let from_sym = val_str(&r[1]).unwrap_or_default();
            let to_sym = val_str(&r[2]);
            let raw_expr = val_str(&r[3]).unwrap_or_default();
            let candidate = to_sym.as_deref().unwrap_or(&raw_expr);
            let matched = match_any(candidate, &cfg.target_symbols, match_symbol)
                || (to_sym.is_none() && match_any(&raw_expr, &cfg.target_symbols, match_symbol));
            if !matched {
                continue;
            }
            let ref_kind = val_str(&r[4]).unwrap_or_default();
            let f_path = val_str(&r[5]).unwrap_or_default();
            let line_no = val_usize(&r[6], 1);
            let col_no = val_usize(&r[7], 1);
            if !seen.insert((f_path.clone(), line_no, col_no, candidate.to_owned())) {
                continue;
            }
            let target_mod = candidate.split(':').next().unwrap_or("").to_owned();
            diagnostics.push(Diagnostic {
                rule_id: rule.id.clone(),
                severity: rule.severity.clone(),
                confidence: "high".to_owned(),
                message: rule.message.clone(),
                primary_location: Location {
                    file: f_path.clone(),
                    line: line_no,
                    col: col_no,
                    symbol: Some(from_sym),
                },
                witness_path: vec![WitnessHop {
                    hop: 1,
                    kind: ref_kind,
                    from_module: mod_id,
                    to_module: target_mod,
                    file: f_path.clone(),
                    line: line_no,
                    col: col_no,
                    snippet: snippets.line(&f_path, line_no),
                }],
                uncertainty: Vec::new(),
                suggested_fix: rule.suggest.clone(),
            });
        }
    }

    Ok(diagnostics)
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
    store: &FactStore,
    snippets: &mut SnippetReader<'_>,
    rule: &RuleSpec,
    cfg: &CallContractConfig,
) -> Result<Vec<Diagnostic>, PywardError> {
    let (_, rows) = store.query(
        "SELECT c.from_module_id, c.from_symbol_id, c.to_symbol_id, c.raw_expr, \
                c.arg_count, c.pos_args_json, c.kwargs_json, c.in_loop, c.in_async, \
                m.file_path, c.line, c.col \
         FROM call_sites c \
         JOIN modules m ON m.id = c.from_module_id \
         ORDER BY m.file_path, c.line, c.col;",
    )?;

    let compiled_regexes: Vec<(&str, Regex)> = cfg
        .forbid_arg_regex
        .iter()
        .filter_map(|(k, pat)| Regex::new(pat).ok().map(|re| (k.as_str(), re)))
        .collect();

    let forbid_kinds: BTreeSet<&str> = cfg.forbid_arg_kinds.iter().map(String::as_str).collect();
    let mut diagnostics = Vec::new();

    for r in rows {
        let mod_id = val_str(&r[0]).unwrap_or_default();
        if !cfg.allow_in_modules.is_empty()
            && match_any(&mod_id, &cfg.allow_in_modules, match_module)
        {
            continue;
        }
        if !cfg.forbid_in_modules.is_empty()
            && !match_any(&mod_id, &cfg.forbid_in_modules, match_module)
        {
            continue;
        }
        let from_sym = val_str(&r[1]).unwrap_or_default();
        let to_sym = val_str(&r[2]);
        let raw_expr = val_str(&r[3]).unwrap_or_default();
        let cand = to_sym.as_deref().unwrap_or(&raw_expr);
        let matched = match_any(cand, &cfg.target_symbols, match_symbol)
            || cfg
                .target_symbols
                .iter()
                .any(|pat| fnmatch_case(&raw_expr, pat));
        if !matched {
            continue;
        }

        let arg_count = val_usize(&r[4], 0);
        let pos_args: Vec<Value> = val_str(&r[5])
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        let kwargs: BTreeMap<String, Value> = val_str(&r[6])
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        let in_loop = val_bool(&r[7]);
        let in_async = val_bool(&r[8]);

        let mut reasons = Vec::new();
        if cfg.forbid_in_async && in_async {
            reasons.push("forbidden inside async function".to_owned());
        }
        if cfg.forbid_in_loop && in_loop {
            reasons.push("forbidden inside loop".to_owned());
        }
        if let Some(min_a) = cfg.min_args
            && arg_count < min_a
        {
            reasons.push(format!("expected >= {min_a} arg(s), got {arg_count}"));
        }
        if let Some(max_a) = cfg.max_args
            && arg_count > max_a
        {
            reasons.push(format!("expected <= {max_a} arg(s), got {arg_count}"));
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

        let f_path = val_str(&r[9]).unwrap_or_default();
        let line_no = val_usize(&r[10], 1);
        let col_no = val_usize(&r[11], 1);
        let target_mod = cand.split(':').next().unwrap_or("").to_owned();
        diagnostics.push(Diagnostic {
            rule_id: rule.id.clone(),
            severity: rule.severity.clone(),
            confidence: "high".to_owned(),
            message: format!("{} ({})", rule.message, reasons.join("; ")),
            primary_location: Location {
                file: f_path.clone(),
                line: line_no,
                col: col_no,
                symbol: Some(from_sym),
            },
            witness_path: vec![WitnessHop {
                hop: 1,
                kind: "call".to_owned(),
                from_module: mod_id,
                to_module: target_mod,
                file: f_path.clone(),
                line: line_no,
                col: col_no,
                snippet: snippets.line(&f_path, line_no),
            }],
            uncertainty: Vec::new(),
            suggested_fix: rule.suggest.clone(),
        });
    }

    Ok(diagnostics)
}

#[derive(Clone)]
struct ContractSymbolInfo {
    id: String,
    mod_id: String,
    name: String,
    kind: String,
    file_path: String,
    line_no: usize,
    col_no: usize,
    end_line: usize,
    ret_ann: Option<String>,
}

#[expect(
    clippy::type_complexity,
    reason = "borrows pre-indexed symbol maps without copying"
)]
struct ContractContext<'a> {
    class_children: &'a HashMap<String, Vec<String>>,
    decs_by_sym: &'a HashMap<String, Vec<(String, Option<String>, String, Option<String>, Value)>>,
    direct_bases: &'a HashMap<String, Vec<(String, Option<String>)>>,
    params_by_sym: &'a HashMap<
        String,
        Vec<(
            String,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
        )>,
    >,
    calls_by_sym: &'a HashMap<String, Vec<(Option<String>, String, String, usize, usize)>>,
    imports_by_mod: &'a HashMap<String, Vec<ModImportEdge>>,
}

impl ContractContext<'_> {
    fn all_bases(&self, cls_id: &str) -> Vec<(String, Option<String>)> {
        let mut visited = BTreeSet::new();
        visited.insert(cls_id.to_owned());
        let mut queue = VecDeque::new();
        queue.push_back(cls_id.to_owned());
        let mut collected = Vec::new();
        while let Some(cur) = queue.pop_front() {
            if let Some(bases) = self.direct_bases.get(&cur) {
                for (base_expr, base_sym) in bases {
                    collected.push((base_expr.clone(), base_sym.clone()));
                    if let Some(bs) = base_sym
                        && visited.insert(bs.clone())
                    {
                        queue.push_back(bs.clone());
                    }
                }
            }
        }
        collected
    }

    fn matches_where(
        &self,
        sym: &ContractSymbolInfo,
        where_filter: &BTreeMap<String, Vec<String>>,
    ) -> bool {
        if let Some(pats) = where_filter.get("in_modules")
            && !match_any(&sym.mod_id, pats, match_module)
        {
            return false;
        }
        if let Some(pats) = where_filter.get("exclude_modules")
            && match_any(&sym.mod_id, pats, match_module)
        {
            return false;
        }
        if let Some(kinds) = where_filter.get("symbol_kind")
            && !kinds.contains(&sym.kind)
        {
            return false;
        }
        if let Some(pats) = where_filter.get("name_matches")
            && !pats.iter().any(|p| fnmatch_case(&sym.name, p))
        {
            return false;
        }
        if let Some(pats) = where_filter.get("decorated_with") {
            let decs = self.decs_by_sym.get(&sym.id);
            let ok = decs.is_some_and(|list| {
                list.iter().any(|(expr, res_id, root, attr, _)| {
                    decorator_matches(expr, root, attr.as_deref(), res_id.as_deref(), pats)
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
            let bases = self.all_bases(&sym.id);
            let ok = bases.iter().any(|(base_expr, base_sym)| {
                base_sym
                    .as_deref()
                    .is_some_and(|bs| match_any(bs, pats, match_symbol))
                    || pats.iter().any(|p| fnmatch_case(base_expr, p))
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
        sym: &ContractSymbolInfo,
        clause: &str,
        val: &ContractClauseValue,
    ) -> (bool, Vec<WitnessHop>) {
        match (clause, val) {
            ("calls", ContractClauseValue::Patterns(patterns)) => {
                let mut search_syms = vec![sym.id.clone()];
                if sym.kind == "class"
                    && let Some(children) = self.class_children.get(&sym.id)
                {
                    search_syms.extend(children.iter().cloned());
                }
                for s_id in &search_syms {
                    if let Some(calls) = self.calls_by_sym.get(s_id) {
                        for (to_sym, raw_expr, f_path, c_line, c_col) in calls {
                            let cand = to_sym.as_deref().unwrap_or(raw_expr);
                            if match_any(cand, patterns, match_symbol)
                                || patterns.iter().any(|p| fnmatch_case(raw_expr, p))
                            {
                                let hop = WitnessHop {
                                    hop: 1,
                                    kind: "call".to_owned(),
                                    from_module: sym.mod_id.clone(),
                                    to_module: cand.split(':').next().unwrap_or("").to_owned(),
                                    file: f_path.clone(),
                                    line: *c_line,
                                    col: *c_col,
                                    snippet: snippets.line(f_path, *c_line),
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
                visited.insert(sym.mod_id.clone());
                let mut queue: VecDeque<(String, ImportPath)> = VecDeque::new();
                queue.push_back((sym.mod_id.clone(), Vec::new()));
                while let Some((cur_mod, path)) = queue.pop_front() {
                    if let Some(edges) = self.imports_by_mod.get(&cur_mod) {
                        for (to_mod, is_int, f_path, i_line, i_col) in edges {
                            let mut new_path = path.clone();
                            new_path.push((
                                cur_mod.clone(),
                                to_mod.clone(),
                                f_path.clone(),
                                *i_line,
                                *i_col,
                            ));
                            if match_any(to_mod, patterns, match_module) {
                                let hops = build_import_hops(snippets, &new_path);
                                return (true, hops);
                            }
                            if *is_int && visited.insert(to_mod.clone()) {
                                queue.push_back((to_mod.clone(), new_path));
                            }
                        }
                    }
                }
                (false, Vec::new())
            }
            ("has_parameter_annotation", ContractClauseValue::Patterns(patterns)) => {
                if let Some(params) = self.params_by_sym.get(&sym.id) {
                    for (_p_name, ann_expr, ann_sym, _, _) in params {
                        if ann_sym
                            .as_deref()
                            .is_some_and(|a| match_any(a, patterns, match_symbol))
                        {
                            return (true, Vec::new());
                        }
                        if let Some(expr) = ann_expr {
                            let cleaned = expr.trim_matches(|c| c == '"' || c == '\'');
                            if patterns.iter().any(|p| fnmatch_case(cleaned, p))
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
                if let Some(params) = self.params_by_sym.get(&sym.id) {
                    for (_p_name, _, _, def_expr, def_call) in params {
                        if def_call
                            .as_deref()
                            .is_some_and(|dc| match_any(dc, patterns, match_symbol))
                        {
                            return (true, Vec::new());
                        }
                        if let Some(expr) = def_expr {
                            let call_head = expr.split('(').next().unwrap_or("").trim();
                            if patterns.iter().any(|p| fnmatch_case(call_head, p)) {
                                return (true, Vec::new());
                            }
                        }
                    }
                }
                (false, Vec::new())
            }
            ("has_decorator", ContractClauseValue::Patterns(patterns)) => {
                if let Some(decs) = self.decs_by_sym.get(&sym.id) {
                    for (expr, res_id, root, attr, _) in decs {
                        if decorator_matches(
                            expr,
                            root,
                            attr.as_deref(),
                            res_id.as_deref(),
                            patterns,
                        ) {
                            return (true, Vec::new());
                        }
                    }
                }
                (false, Vec::new())
            }
            ("has_decorator_kwarg", ContractClauseValue::Patterns(patterns)) => {
                if let Some(decs) = self.decs_by_sym.get(&sym.id) {
                    for (_, _, _, _, arg_summary) in decs {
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
                if let Some(decs) = self.decs_by_sym.get(&sym.id) {
                    for (_, _, _, _, arg_summary) in decs {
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
                let all_typed = self.params_by_sym.get(&sym.id).is_none_or(|params| {
                    params
                        .iter()
                        .filter(|(p_name, _, _, _, _)| {
                            !(sym.kind == "method" && matches!(p_name.as_str(), "self" | "cls"))
                        })
                        .all(|(_, ann_expr, _, _, _)| ann_expr.is_some())
                });
                (if *val { all_typed } else { !all_typed }, Vec::new())
            }
            ("require_return_annotation", ContractClauseValue::Bool(val)) => {
                let has_ret = sym.ret_ann.is_some();
                (if *val { has_ret } else { !has_ret }, Vec::new())
            }
            ("max_lines", ContractClauseValue::PositiveInt(max_l)) => {
                let len = sym.end_line.saturating_sub(sym.line_no) + 1;
                (len <= *max_l, Vec::new())
            }
            _ => (false, Vec::new()),
        }
    }
}

fn eval_require_contract(
    store: &FactStore,
    snippets: &mut SnippetReader<'_>,
    rule: &RuleSpec,
    cfg: &RequireContractConfig,
) -> Result<Vec<Diagnostic>, PywardError> {
    let (_, sym_rows) = store.query(
        "SELECT s.id, s.module_id, s.parent_symbol_id, s.name, s.kind, \
                m.file_path, s.line, s.col, s.end_line, s.return_annotation_expr \
         FROM symbols s \
         JOIN modules m ON m.id = s.module_id \
         ORDER BY m.file_path, s.line, s.col;",
    )?;
    let mut symbols = Vec::with_capacity(sym_rows.len());
    let mut class_children: HashMap<String, Vec<String>> = HashMap::new();
    for r in sym_rows {
        let sid = val_str(&r[0]).unwrap_or_default();
        let pid = val_str(&r[2]);
        if let Some(ref p_id) = pid {
            class_children
                .entry(p_id.clone())
                .or_default()
                .push(sid.clone());
        }
        symbols.push(ContractSymbolInfo {
            id: sid,
            mod_id: val_str(&r[1]).unwrap_or_default(),
            name: val_str(&r[3]).unwrap_or_default(),
            kind: val_str(&r[4]).unwrap_or_default(),
            file_path: val_str(&r[5]).unwrap_or_default(),
            line_no: val_usize(&r[6], 1),
            col_no: val_usize(&r[7], 1),
            end_line: val_usize(&r[8], 1),
            ret_ann: val_str(&r[9]),
        });
    }

    let (_, dec_rows) = store.query(
        "SELECT target_symbol_id, decorator_expr, resolved_symbol_id, \
                root_name, attr_name, arg_summary_json \
         FROM decorators;",
    )?;
    #[expect(
        clippy::type_complexity,
        reason = "local map tuple mirrors decorator table projection"
    )]
    let mut decs_by_sym: HashMap<
        String,
        Vec<(String, Option<String>, String, Option<String>, Value)>,
    > = HashMap::new();
    for r in dec_rows {
        let target_id = val_str(&r[0]).unwrap_or_default();
        let arg_summary = val_str(&r[5])
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            .filter(Value::is_object)
            .unwrap_or_else(|| Value::Object(serde_json::Map::new()));
        decs_by_sym.entry(target_id).or_default().push((
            val_str(&r[1]).unwrap_or_default(),
            val_str(&r[2]),
            val_str(&r[3]).unwrap_or_default(),
            val_str(&r[4]),
            arg_summary,
        ));
    }

    let (_, inh_rows) =
        store.query("SELECT class_symbol_id, base_expr, base_symbol_id FROM inherits;")?;
    let mut direct_bases: HashMap<String, Vec<(String, Option<String>)>> = HashMap::new();
    for r in inh_rows {
        direct_bases
            .entry(val_str(&r[0]).unwrap_or_default())
            .or_default()
            .push((val_str(&r[1]).unwrap_or_default(), val_str(&r[2])));
    }

    let (_, param_rows) = store.query(
        "SELECT symbol_id, name, annotation_expr, annotation_symbol_id, \
                default_expr, default_call_symbol_id \
         FROM parameters;",
    )?;
    #[expect(
        clippy::type_complexity,
        reason = "local map tuple mirrors parameter table projection"
    )]
    let mut params_by_sym: HashMap<
        String,
        Vec<(
            String,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
        )>,
    > = HashMap::new();
    for r in param_rows {
        params_by_sym
            .entry(val_str(&r[0]).unwrap_or_default())
            .or_default()
            .push((
                val_str(&r[1]).unwrap_or_default(),
                val_str(&r[2]),
                val_str(&r[3]),
                val_str(&r[4]),
                val_str(&r[5]),
            ));
    }

    let (_, call_rows) = store.query(
        "SELECT r.from_symbol_id, r.to_symbol_id, r.raw_expr, m.file_path, r.line, r.col \
         FROM refs r \
         JOIN modules m ON m.id = r.from_module_id \
         WHERE r.ref_kind = 'call';",
    )?;
    #[expect(
        clippy::type_complexity,
        reason = "local map tuple mirrors call-ref projection"
    )]
    let mut calls_by_sym: HashMap<String, Vec<(Option<String>, String, String, usize, usize)>> =
        HashMap::new();
    for r in call_rows {
        calls_by_sym
            .entry(val_str(&r[0]).unwrap_or_default())
            .or_default()
            .push((
                val_str(&r[1]),
                val_str(&r[2]).unwrap_or_default(),
                val_str(&r[3]).unwrap_or_default(),
                val_usize(&r[4], 1),
                val_usize(&r[5], 1),
            ));
    }

    let tc_filter = if cfg.ignore_type_checking {
        "WHERE i.is_type_checking = 0"
    } else {
        ""
    };
    let imp_sql = format!(
        "SELECT i.from_module_id, i.to_module_id, i.is_internal, m.file_path, i.line, i.col \
         FROM imports i \
         JOIN modules m ON m.id = i.from_module_id \
         {tc_filter};"
    );
    let (_, imp_rows) = store.query(&imp_sql)?;
    let mut imports_by_mod: HashMap<String, Vec<ModImportEdge>> = HashMap::new();
    for r in imp_rows {
        imports_by_mod
            .entry(val_str(&r[0]).unwrap_or_default())
            .or_default()
            .push((
                val_str(&r[1]).unwrap_or_default(),
                val_bool(&r[2]),
                val_str(&r[3]).unwrap_or_default(),
                val_usize(&r[4], 1),
                val_usize(&r[5], 1),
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

        if !cfg.require_any.is_empty() {
            let any_ok = cfg
                .require_any
                .iter()
                .any(|(clause, val)| ctx.check_clause(snippets, sym, clause, val).0);
            if !any_ok {
                let parts: Vec<String> =
                    cfg.require_any.keys().map(|k| format!("{k}=...")).collect();
                failed_reasons.push(format!("missing required any-of: {}", parts.join(", ")));
            }
        }
        for (clause, val) in &cfg.require_all {
            if !ctx.check_clause(snippets, sym, clause, val).0 {
                failed_reasons.push(format!("missing required {clause}"));
            }
        }
        for (clause, val) in &cfg.forbid {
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
                    file: sym.file_path.clone(),
                    line: sym.line_no,
                    col: sym.col_no,
                    symbol: Some(sym.id.clone()),
                },
                witness_path: witness,
                uncertainty: Vec::new(),
                suggested_fix: rule.suggest.clone(),
            });
        }
    }

    Ok(diagnostics)
}

fn eval_dead_symbols(
    store: &mut FactStore,
    root: &Path,
    rule: &RuleSpec,
    cfg: &DeadSymbolsConfig,
) -> Result<Vec<Diagnostic>, PywardError> {
    let min_conf_rank = confidence_rank(&cfg.min_confidence);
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

    let (_, mod_rows) = store.query("SELECT id, file_path, has_explicit_all FROM modules;")?;
    let mut mod_explicit_all = HashMap::new();
    for r in mod_rows {
        mod_explicit_all.insert(val_str(&r[0]).unwrap_or_default(), val_bool(&r[2]));
    }

    let (_, sym_rows) = store.query(
        "SELECT s.id, s.module_id, s.parent_symbol_id, s.name, s.kind, \
                s.is_exported, m.file_path, s.line, s.col \
         FROM symbols s \
         JOIN modules m ON m.id = s.module_id \
         ORDER BY m.file_path, s.line, s.col;",
    )?;
    let mut ordered_sym_ids = Vec::with_capacity(sym_rows.len());
    #[expect(
        clippy::type_complexity,
        reason = "local symbol tuple avoids a single-use row wrapper"
    )]
    let mut symbols: HashMap<
        String,
        (
            String,
            Option<String>,
            String,
            String,
            bool,
            String,
            usize,
            usize,
        ),
    > = HashMap::with_capacity(sym_rows.len());
    for r in sym_rows {
        let sid = val_str(&r[0]).unwrap_or_default();
        ordered_sym_ids.push(sid.clone());
        symbols.insert(
            sid,
            (
                val_str(&r[1]).unwrap_or_default(),
                val_str(&r[2]),
                val_str(&r[3]).unwrap_or_default(),
                val_str(&r[4]).unwrap_or_default(),
                val_bool(&r[5]),
                val_str(&r[6]).unwrap_or_default(),
                val_usize(&r[7], 1),
                val_usize(&r[8], 1),
            ),
        );
    }

    let (_, dec_rows) = store.query(
        "SELECT target_symbol_id, decorator_expr, resolved_symbol_id, root_name, attr_name \
         FROM decorators;",
    )?;
    #[expect(
        clippy::type_complexity,
        reason = "local decorator tuple avoids a single-use row wrapper"
    )]
    let mut decs_by_sym: HashMap<
        String,
        Vec<(String, Option<String>, String, Option<String>)>,
    > = HashMap::new();
    for r in dec_rows {
        decs_by_sym
            .entry(val_str(&r[0]).unwrap_or_default())
            .or_default()
            .push((
                val_str(&r[1]).unwrap_or_default(),
                val_str(&r[2]),
                val_str(&r[3]).unwrap_or_default(),
                val_str(&r[4]),
            ));
    }

    let (_, inh_rows) =
        store.query("SELECT class_symbol_id, base_expr, base_symbol_id FROM inherits;")?;
    let (_, param_rows) = store.query(
        "SELECT symbol_id, annotation_symbol_id, default_call_symbol_id, default_expr FROM parameters;",
    )?;

    let mut roots = BTreeSet::new();
    let ep_pack_set: BTreeSet<&str> = cfg.entrypoint_packs.iter().map(String::as_str).collect();
    let (_, ep_rows) = store.query("SELECT symbol_id, pack FROM entrypoints;")?;
    for r in ep_rows {
        let ep_sym = val_str(&r[0]).unwrap_or_default();
        let pack_str = val_str(&r[1]).unwrap_or_default();
        if ep_pack_set.is_empty()
            || ep_pack_set.contains(pack_str.as_str())
            || !BUILTIN_PACKS.contains(&pack_str.as_str())
        {
            roots.insert(ep_sym);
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

    for sid in &ordered_sym_ids {
        let Some((mid, _, _name, _kind, is_exp, _, _, _)) = symbols.get(sid) else {
            continue;
        };
        if !ep_mods.is_empty() && match_any(mid, ep_mods, match_module) {
            roots.insert(sid.clone());
        }
        if !ep_syms.is_empty() && match_any(sid, ep_syms, match_symbol) {
            roots.insert(sid.clone());
        }
        if !ep_decs.is_empty()
            && decs_by_sym.get(sid).is_some_and(|decs| {
                decs.iter().any(|(expr, res_id, root_name, attr_name)| {
                    decorator_matches(
                        expr,
                        root_name,
                        attr_name.as_deref(),
                        res_id.as_deref(),
                        ep_decs,
                    )
                })
            })
        {
            roots.insert(sid.clone());
        }
        if cfg.ignore_public_all_exports
            && mod_explicit_all.get(mid).copied().unwrap_or(false)
            && *is_exp
        {
            roots.insert(sid.clone());
        }
    }

    let mut adj: HashMap<String, BTreeSet<String>> = HashMap::new();
    let add_edge =
        |adj: &mut HashMap<String, BTreeSet<String>>, src: Option<&str>, dst: Option<&str>| {
            if let (Some(s), Some(d)) = (src, dst)
                && symbols.contains_key(d)
            {
                adj.entry(s.to_owned()).or_default().insert(d.to_owned());
            }
        };

    let (_, ref_rows) =
        store.query("SELECT from_module_id, from_symbol_id, to_symbol_id FROM refs;")?;
    for r in ref_rows {
        let fmod = val_str(&r[0]);
        let fsym = val_str(&r[1]);
        if let Some(tsym) = val_str(&r[2]) {
            add_edge(&mut adj, fsym.as_deref(), Some(&tsym));
            add_edge(&mut adj, fmod.as_deref(), Some(&tsym));
        }
    }
    for r in inh_rows {
        let cls_id = val_str(&r[0]);
        let base_sym = val_str(&r[2]);
        add_edge(&mut adj, cls_id.as_deref(), base_sym.as_deref());
    }
    let (_, imp_rows) = store.query(
        "SELECT from_module_id, in_symbol_id, target_symbol_id FROM imports WHERE target_symbol_id IS NOT NULL;",
    )?;
    for r in imp_rows {
        let fmod = val_str(&r[0]);
        let insym = val_str(&r[1]);
        let tsym = val_str(&r[2]);
        let src = insym.as_deref().or(fmod.as_deref());
        add_edge(&mut adj, src, tsym.as_deref());
    }
    let (_, rx_rows) =
        store.query("SELECT exporting_module_id, target_symbol_id FROM reexports;")?;
    for r in rx_rows {
        let exp_mod = val_str(&r[0]);
        let tsym = val_str(&r[1]);
        add_edge(&mut adj, exp_mod.as_deref(), tsym.as_deref());
    }
    for (target_id, decs) in &decs_by_sym {
        for (_, res_id, _, _) in decs {
            add_edge(&mut adj, Some(target_id.as_str()), res_id.as_deref());
        }
    }
    for r in param_rows {
        let sid = val_str(&r[0]);
        let ann_sym = val_str(&r[1]);
        let def_call = val_str(&r[2]);
        add_edge(&mut adj, sid.as_deref(), ann_sym.as_deref());
        add_edge(&mut adj, sid.as_deref(), def_call.as_deref());
    }
    for (sid, (_, pid, name, kind, _, _, _, _)) in &symbols {
        if kind == "method"
            && let Some(parent_id) = pid
        {
            add_edge(&mut adj, Some(sid.as_str()), Some(parent_id.as_str()));
            if name.starts_with("__") && name.ends_with("__") {
                add_edge(&mut adj, Some(parent_id.as_str()), Some(sid.as_str()));
            }
        }
    }

    let mut reachable = BTreeSet::new();
    let mut queue: VecDeque<String> = roots.into_iter().collect();
    while let Some(cur) = queue.pop_front() {
        if !reachable.insert(cur.clone()) {
            continue;
        }
        if let Some(nexts) = adj.get(&cur) {
            for nxt in nexts {
                if !reachable.contains(nxt) {
                    queue.push_back(nxt.clone());
                }
            }
        }
    }

    let (_, dyn_rows) = store.query(
        "SELECT d.module_id, d.kind, d.target_hint, m.file_path, d.line, d.col \
         FROM dynamic_escapes d \
         JOIN modules m ON m.id = d.module_id;",
    )?;
    let mut escapes_by_mod: HashMap<String, Vec<UncertaintyNote>> = HashMap::new();
    for r in dyn_rows {
        let dmod = val_str(&r[0]).unwrap_or_default();
        let dkind = val_str(&r[1]).unwrap_or_default();
        let dhint = val_str(&r[2]);
        let dfile = val_str(&r[3]).unwrap_or_default();
        let dline = val_usize(&r[4], 1);
        let dcol = val_usize(&r[5], 1);
        let detail = match &dhint {
            Some(h) => format!("Dynamic {dkind} ({h})"),
            None => format!("Dynamic {dkind}"),
        };
        let note = UncertaintyNote {
            kind: dkind.clone(),
            file: dfile,
            line: dline,
            col: dcol,
            detail,
        };
        escapes_by_mod.entry(dmod).or_default().push(note.clone());
        if dkind == "wildcard_import"
            && let Some(hint) = dhint
        {
            escapes_by_mod.entry(hint).or_default().push(note);
        }
    }

    let include_kinds: BTreeSet<&str> = cfg.include_kinds.iter().map(String::as_str).collect();
    let mut diagnostics = Vec::new();
    for sid in ordered_sym_ids {
        let Some((mid, _, name, kind, _, fpath, line_no, col_no)) = symbols.get(&sid) else {
            continue;
        };
        if !include_kinds.contains(kind.as_str()) {
            continue;
        }
        if cfg.ignore_dunder && name.starts_with("__") && name.ends_with("__") && name.len() > 4 {
            continue;
        }
        if let Some((base_sid, _)) = sid.split_once('#')
            && reachable.contains(base_sid)
        {
            continue;
        }
        if reachable.contains(&sid) {
            continue;
        }

        let notes = if cfg.downgrade_on_dynamic_escapes {
            escapes_by_mod.get(mid).cloned().unwrap_or_default()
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
                file: fpath.clone(),
                line: *line_no,
                col: *col_no,
                symbol: Some(sid),
            },
            witness_path: Vec::new(),
            uncertainty: notes,
            suggested_fix: rule.suggest.clone(),
        });
    }

    Ok(diagnostics)
}

fn eval_sql_query(store: &FactStore, rule: &RuleSpec) -> Result<Vec<Diagnostic>, PywardError> {
    let Some(sql) = rule.query.as_deref() else {
        return Err(PywardError::RuleValidation(format!(
            "Rule '{}' has neither preset nor query.",
            rule.id
        )));
    };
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

/// Evaluate a single `RuleSpec` against an indexed `FactStore`.
pub fn evaluate_rule(
    store: &mut FactStore,
    root: &Path,
    rule: &RuleSpec,
) -> Result<Vec<Diagnostic>, PywardError> {
    let mut snippets = SnippetReader::new(root);
    let diags = if rule.query.is_some() {
        eval_sql_query(store, rule)?
    } else if let Some(ref cfg) = rule.config {
        match cfg {
            PresetConfig::ForbidImportPath(c) => {
                eval_forbid_import_path(store, &mut snippets, rule, c)?
            }
            PresetConfig::RestrictImport(c) => eval_restrict_import(store, &mut snippets, rule, c)?,
            PresetConfig::ForbidUsage(c) => eval_forbid_usage(store, &mut snippets, rule, c)?,
            PresetConfig::CallContract(c) => eval_call_contract(store, &mut snippets, rule, c)?,
            PresetConfig::RequireContract(c) => {
                eval_require_contract(store, &mut snippets, rule, c)?
            }
            PresetConfig::DeadSymbols(c) => eval_dead_symbols(store, root, rule, c)?,
        }
    } else {
        return Err(PywardError::RuleValidation(format!(
            "Unsupported rule preset: {:?}",
            rule.preset
        )));
    };

    Ok(apply_suppressions(root, std::slice::from_ref(rule), diags))
}

/// Evaluate all `rules` and return deterministically sorted diagnostics.
pub fn evaluate_rules(
    store: &mut FactStore,
    root: &Path,
    rules: &[RuleSpec],
) -> Result<Vec<Diagnostic>, PywardError> {
    let mut all_diags = Vec::new();
    for rule in rules {
        all_diags.extend(evaluate_rule(store, root, rule)?);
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
