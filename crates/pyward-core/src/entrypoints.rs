use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::fs;
use std::path::Path;

use rusqlite::params;
use serde_json::Value;

use crate::error::PywardError;
use crate::store::FactStore;

/// Built-in framework & project entry-point pack names.
pub const BUILTIN_PACKS: [&str; 5] = [
    "fastapi",
    "pytest",
    "pydantic",
    "cli-main",
    "pyproject-scripts",
];

fn is_fastapi_decorator_attr(attr: &str) -> bool {
    matches!(
        attr,
        "get"
            | "post"
            | "put"
            | "delete"
            | "patch"
            | "options"
            | "head"
            | "websocket"
            | "api_route"
            | "route"
            | "on_event"
            | "middleware"
            | "exception_handler"
    )
}

fn is_pydantic_validator_name(name: &str) -> bool {
    matches!(
        name,
        "field_validator"
            | "model_validator"
            | "validator"
            | "root_validator"
            | "computed_field"
            | "field_serializer"
            | "model_serializer"
    )
}

fn is_cli_decorator_attr(attr: &str) -> bool {
    matches!(attr, "command" | "callback" | "group")
}

fn value_as_str(val: &Value) -> Option<String> {
    match val {
        Value::String(s) => Some(s.clone()),
        Value::Null => None,
        other => Some(other.to_string()),
    }
}

fn value_as_i64(val: &Value) -> Option<i64> {
    match val {
        Value::Number(n) => n.as_i64(),
        _ => None,
    }
}

fn value_as_bool(val: &Value) -> bool {
    match val {
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_i64().is_some_and(|i| i != 0),
        _ => false,
    }
}

/// Detect framework and project entry points and populate `entrypoints`.
pub fn populate_entrypoints(
    store: &mut FactStore,
    root: &Path,
    packs: Option<&[String]>,
) -> Result<usize, PywardError> {
    let requested: Vec<String> = match packs {
        Some(p) => p.to_vec(),
        None => BUILTIN_PACKS.iter().map(|&s| s.to_owned()).collect(),
    };
    if requested.is_empty() {
        return Ok(0);
    }
    let requested_set: BTreeSet<&str> = requested.iter().map(String::as_str).collect();

    let (_, mod_rows) = store.query("SELECT id, has_main_guard FROM modules;")?;
    let mut main_guard_mods = BTreeSet::new();
    for r in mod_rows {
        if value_as_bool(&r[1])
            && let Some(mid) = value_as_str(&r[0])
        {
            main_guard_mods.insert(mid);
        }
    }

    let (_, sym_rows) =
        store.query("SELECT id, module_id, parent_symbol_id, name, kind FROM symbols;")?;
    let mut symbols: BTreeMap<String, (String, Option<String>, String, String)> = BTreeMap::new();
    let mut children_by_parent: HashMap<String, Vec<String>> = HashMap::new();
    for r in sym_rows {
        let Some(sid) = value_as_str(&r[0]) else {
            continue;
        };
        let mid = value_as_str(&r[1]).unwrap_or_default();
        let pid = value_as_str(&r[2]);
        let name = value_as_str(&r[3]).unwrap_or_default();
        let kind = value_as_str(&r[4]).unwrap_or_default();
        if let Some(ref p_id) = pid {
            children_by_parent
                .entry(p_id.clone())
                .or_default()
                .push(sid.clone());
        }
        symbols.insert(sid, (mid, pid, name, kind));
    }

    let (_, dec_rows) =
        store.query("SELECT target_symbol_id, root_name, attr_name FROM decorators;")?;
    let mut decs_by_sym: HashMap<String, Vec<(String, Option<String>)>> = HashMap::new();
    for r in dec_rows {
        if let Some(target_id) = value_as_str(&r[0]) {
            let root_name = value_as_str(&r[1]).unwrap_or_default();
            let attr_name = value_as_str(&r[2]);
            decs_by_sym
                .entry(target_id)
                .or_default()
                .push((root_name, attr_name));
        }
    }

    let (_, inh_rows) =
        store.query("SELECT class_symbol_id, base_expr, base_symbol_id FROM inherits;")?;
    let mut bases_by_class: HashMap<String, Vec<(String, Option<String>)>> = HashMap::new();
    let mut subclasses_by_base: HashMap<String, Vec<String>> = HashMap::new();
    for r in inh_rows {
        let Some(cls_id) = value_as_str(&r[0]) else {
            continue;
        };
        let base_expr = value_as_str(&r[1]).unwrap_or_default();
        let base_sym = value_as_str(&r[2]);
        bases_by_class
            .entry(cls_id.clone())
            .or_default()
            .push((base_expr, base_sym.clone()));
        if let Some(b_sym) = base_sym {
            subclasses_by_base.entry(b_sym).or_default().push(cls_id);
        }
    }

    let (_, param_rows) = store
        .query("SELECT symbol_id, default_call_symbol_id, default_expr, line FROM parameters;")?;
    let (_, ref_rows) = store.query(
        "SELECT from_symbol_id, to_symbol_id, ref_kind, line FROM refs WHERE to_symbol_id IS NOT NULL;",
    )?;
    let (_, cs_rows) = store.query(
        "SELECT from_module_id, from_symbol_id, to_symbol_id, raw_expr, kwargs_json, line FROM call_sites;",
    )?;

    let mut rows_to_insert: BTreeMap<(String, String), String> = BTreeMap::new();
    let add_ep = |rows: &mut BTreeMap<(String, String), String>,
                  symbol_id: Option<&str>,
                  pack: &str,
                  reason: String| {
        if let Some(sid) = symbol_id
            && symbols.contains_key(sid)
        {
            rows.entry((sid.to_owned(), pack.to_owned()))
                .or_insert(reason);
        }
    };

    // 1. FastAPI pack
    if requested_set.contains("fastapi") {
        let mut fastapi_roots = BTreeSet::new();
        for sid in symbols.keys() {
            if let Some(decs) = decs_by_sym.get(sid) {
                for (root_name, attr_name) in decs {
                    if let Some(attr) = attr_name.as_deref()
                        && (matches!(root_name.as_str(), "router" | "app")
                            || root_name.ends_with("_router"))
                        && is_fastapi_decorator_attr(attr)
                    {
                        add_ep(
                            &mut rows_to_insert,
                            Some(sid),
                            "fastapi",
                            format!("FastAPI decorator @{root_name}.{attr}"),
                        );
                        fastapi_roots.insert(sid.clone());
                    }
                }
            }
        }

        // FastAPI(lifespan=...)
        for r in &cs_rows {
            let from_mod = value_as_str(&r[0]).unwrap_or_default();
            let to_sym = value_as_str(&r[2]);
            let raw_expr = value_as_str(&r[3]).unwrap_or_default();
            let kwargs_json = value_as_str(&r[4]).unwrap_or_default();
            let line_no = value_as_i64(&r[5]).unwrap_or(0);

            if raw_expr == "FastAPI" || to_sym.as_deref().is_some_and(|s| s.ends_with(":FastAPI")) {
                let kwargs: Value = serde_json::from_str(&kwargs_json).unwrap_or(Value::Null);
                if let Some(lifespan_info) = kwargs.get("lifespan")
                    && lifespan_info.get("kind").and_then(Value::as_str) == Some("name")
                {
                    let target_name = lifespan_info
                        .get("expr")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let mut matched_sym: Option<String> = None;
                    for rr in &ref_rows {
                        let t_id = value_as_str(&rr[1]).unwrap_or_default();
                        let r_kind = value_as_str(&rr[2]).unwrap_or_default();
                        let r_line = value_as_i64(&rr[3]).unwrap_or(-1);
                        if r_line == line_no
                            && r_kind == "load"
                            && t_id.ends_with(&format!(":{target_name}"))
                        {
                            matched_sym = Some(t_id);
                            break;
                        }
                    }
                    if matched_sym.is_none() {
                        let cand = format!("{from_mod}:{target_name}");
                        if symbols.contains_key(&cand) {
                            matched_sym = Some(cand);
                        }
                    }
                    add_ep(
                        &mut rows_to_insert,
                        matched_sym.as_deref(),
                        "fastapi",
                        "FastAPI lifespan handler".to_owned(),
                    );
                }
            }
        }

        // Depends(fn) callbacks referenced from FastAPI routes or parameter defaults
        for r in &param_rows {
            let Some(sym_id) = value_as_str(&r[0]) else {
                continue;
            };
            let def_call = value_as_str(&r[1]);
            let def_expr = value_as_str(&r[2]);
            let p_line = value_as_i64(&r[3]).unwrap_or(-1);
            if fastapi_roots.contains(&sym_id)
                && def_expr.as_deref().is_some_and(|e| e.contains("Depends"))
            {
                if let Some(ref dc) = def_call {
                    add_ep(
                        &mut rows_to_insert,
                        Some(dc),
                        "fastapi",
                        "FastAPI Depends() provider".to_owned(),
                    );
                }
                for rr in &ref_rows {
                    let fs = value_as_str(&rr[0]).unwrap_or_default();
                    let t_id = value_as_str(&rr[1]).unwrap_or_default();
                    let r_kind = value_as_str(&rr[2]).unwrap_or_default();
                    let r_line = value_as_i64(&rr[3]).unwrap_or(-1);
                    if fs == sym_id
                        && r_line == p_line
                        && r_kind == "load"
                        && def_call.as_deref() != Some(t_id.as_str())
                    {
                        add_ep(
                            &mut rows_to_insert,
                            Some(&t_id),
                            "fastapi",
                            "FastAPI Depends() target".to_owned(),
                        );
                    }
                }
            }
        }
    }

    // 2. pytest pack
    if requested_set.contains("pytest") {
        for (sid, (mid, _pid, name, kind)) in &symbols {
            if matches!(kind.as_str(), "function" | "async_function") && name.starts_with("test_") {
                add_ep(
                    &mut rows_to_insert,
                    Some(sid),
                    "pytest",
                    "pytest test function".to_owned(),
                );
            } else if kind == "class" && name.starts_with("Test") {
                add_ep(
                    &mut rows_to_insert,
                    Some(sid),
                    "pytest",
                    "pytest test class".to_owned(),
                );
                if let Some(children) = children_by_parent.get(sid) {
                    for child_id in children {
                        if let Some((_, _, c_name, _)) = symbols.get(child_id)
                            && (c_name.starts_with("test_")
                                || c_name.starts_with("setup_")
                                || c_name.starts_with("teardown_"))
                        {
                            add_ep(
                                &mut rows_to_insert,
                                Some(child_id),
                                "pytest",
                                "pytest test class method".to_owned(),
                            );
                        }
                    }
                }
            } else if (mid == "conftest" || mid.ends_with(".conftest"))
                && name.starts_with("pytest_")
            {
                add_ep(
                    &mut rows_to_insert,
                    Some(sid),
                    "pytest",
                    "pytest conftest hook".to_owned(),
                );
            } else if decs_by_sym.get(sid).is_some_and(|decs| {
                decs.iter().any(|(root_name, attr_name)| {
                    root_name == "fixture"
                        || attr_name.as_deref() == Some("fixture")
                        || root_name == "mark"
                })
            }) {
                add_ep(
                    &mut rows_to_insert,
                    Some(sid),
                    "pytest",
                    "pytest fixture or marker".to_owned(),
                );
            }
        }
    }

    // 3. pydantic pack
    if requested_set.contains("pydantic") {
        let mut pydantic_queue = VecDeque::new();
        let mut seen_models = BTreeSet::new();
        for (cls_id, bases) in &bases_by_class {
            if bases.iter().any(|(b_expr, b_sym)| {
                b_expr.ends_with("BaseModel")
                    || b_sym.as_deref().is_some_and(|s| s.ends_with(":BaseModel"))
            }) {
                add_ep(
                    &mut rows_to_insert,
                    Some(cls_id),
                    "pydantic",
                    "Pydantic BaseModel subclass".to_owned(),
                );
                seen_models.insert(cls_id.clone());
                pydantic_queue.push_back(cls_id.clone());
            }
        }
        while let Some(cur) = pydantic_queue.pop_front() {
            if let Some(subs) = subclasses_by_base.get(&cur) {
                for sub in subs {
                    if seen_models.insert(sub.clone()) {
                        add_ep(
                            &mut rows_to_insert,
                            Some(sub),
                            "pydantic",
                            "Transitive Pydantic BaseModel subclass".to_owned(),
                        );
                        pydantic_queue.push_back(sub.clone());
                    }
                }
            }
        }
        for sid in symbols.keys() {
            if let Some(decs) = decs_by_sym.get(sid) {
                for (root_name, attr_name) in decs {
                    if is_pydantic_validator_name(root_name)
                        || attr_name.as_deref().is_some_and(is_pydantic_validator_name)
                    {
                        let label = attr_name.as_deref().unwrap_or(root_name);
                        add_ep(
                            &mut rows_to_insert,
                            Some(sid),
                            "pydantic",
                            format!("Pydantic @{label}"),
                        );
                    }
                }
            }
        }
    }

    // 4. cli-main pack
    if requested_set.contains("cli-main") {
        for mod_id in &main_guard_mods {
            add_ep(
                &mut rows_to_insert,
                Some(mod_id),
                "cli-main",
                "if __name__ == '__main__' guard".to_owned(),
            );
        }
        for sid in symbols.keys() {
            if let Some(decs) = decs_by_sym.get(sid) {
                for (root_name, attr_name) in decs {
                    if attr_name.as_deref().is_some_and(is_cli_decorator_attr)
                        || matches!(root_name.as_str(), "command" | "group")
                    {
                        let suffix = attr_name
                            .as_deref()
                            .map_or_else(String::new, |a| format!(".{a}"));
                        add_ep(
                            &mut rows_to_insert,
                            Some(sid),
                            "cli-main",
                            format!("CLI @{root_name}{suffix}"),
                        );
                    }
                }
            }
        }
    }

    // 5. pyproject-scripts pack
    if requested_set.contains("pyproject-scripts") {
        let pyproject_path = root.join("pyproject.toml");
        if pyproject_path.is_file()
            && let Ok(text) = fs::read_to_string(&pyproject_path)
            && let Ok(toml::Value::Table(doc)) = text.parse::<toml::Value>()
            && let Some(toml::Value::Table(project)) = doc.get("project")
        {
            let mut sections: Vec<(String, Option<&toml::Value>)> = vec![
                ("[project.scripts]".to_owned(), project.get("scripts")),
                (
                    "[project.gui-scripts]".to_owned(),
                    project.get("gui-scripts"),
                ),
            ];
            if let Some(toml::Value::Table(eps)) = project.get("entry-points") {
                for (group_name, group_val) in eps {
                    sections.push((
                        format!("[project.entry-points.{group_name}]"),
                        Some(group_val),
                    ));
                }
            }
            for (section_label, val_opt) in sections {
                let Some(toml::Value::Table(mapping)) = val_opt else {
                    continue;
                };
                for (ep_name, target_val) in mapping {
                    let Some(target_spec) = target_val.as_str() else {
                        continue;
                    };
                    let Some((mod_part, attr_part)) = target_spec.split_once(':') else {
                        continue;
                    };
                    let clean_attr = attr_part.split('[').next().unwrap_or("").trim();
                    let cand_id = format!("{}:{clean_attr}", mod_part.trim());
                    add_ep(
                        &mut rows_to_insert,
                        Some(&cand_id),
                        "pyproject-scripts",
                        format!("pyproject.toml {section_label} '{ep_name}'"),
                    );
                }
            }
        }
    }

    let inserted_count = rows_to_insert.len();
    let tx = store.conn_mut().transaction()?;
    {
        let mut del_stmt = tx.prepare("DELETE FROM entrypoints WHERE pack = ?1;")?;
        for pack in &requested {
            del_stmt.execute([pack])?;
        }
    }
    {
        let mut ins_stmt = tx.prepare(
            "INSERT OR REPLACE INTO entrypoints(symbol_id, reason, pack) VALUES (?1, ?2, ?3);",
        )?;
        for ((sid, pack), reason) in rows_to_insert {
            ins_stmt.execute(params![sid, reason, pack])?;
        }
    }
    tx.commit()?;

    Ok(inserted_count)
}
