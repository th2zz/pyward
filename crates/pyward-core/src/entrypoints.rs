use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::fs;
use std::path::Path;

use serde_json::Value;

use crate::error::PywardError;
use crate::models::{EntrypointMap, RawSymbol, ResolvedWorkspace};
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

/// Detect framework and project entry points directly from an in-memory `ResolvedWorkspace`.
pub fn detect_entrypoints(
    workspace: &ResolvedWorkspace,
    root: &Path,
    packs: Option<&[String]>,
) -> EntrypointMap {
    let requested: Vec<String> = match packs {
        Some(p) => p.to_vec(),
        None => BUILTIN_PACKS.iter().map(|&s| s.to_owned()).collect(),
    };
    if requested.is_empty() {
        return EntrypointMap::new();
    }
    let requested_set: BTreeSet<&str> = requested.iter().map(String::as_str).collect();

    let main_guard_mods: BTreeSet<&str> = workspace
        .modules
        .iter()
        .filter(|m| m.has_main_guard)
        .map(|m| m.module_id.as_str())
        .collect();

    let mut symbols: BTreeMap<&str, &RawSymbol> = BTreeMap::new();
    let mut children_by_parent: HashMap<&str, Vec<&str>> = HashMap::new();
    for s in &workspace.symbols {
        symbols.insert(s.id.as_str(), s);
        if let Some(ref pid) = s.parent_symbol_id {
            children_by_parent
                .entry(pid.as_str())
                .or_default()
                .push(s.id.as_str());
        }
    }

    let mut decs_by_sym: HashMap<&str, Vec<(&str, Option<&str>)>> = HashMap::new();
    for dec in &workspace.decorators {
        decs_by_sym
            .entry(dec.target_symbol_id.as_str())
            .or_default()
            .push((dec.root_name.as_str(), dec.attr_name.as_deref()));
    }

    let mut bases_by_class: HashMap<&str, Vec<(&str, Option<&str>)>> = HashMap::new();
    let mut subclasses_by_base: HashMap<&str, Vec<&str>> = HashMap::new();
    for inh in &workspace.inherits {
        let base_sym = inh.base_symbol_id.as_deref();
        bases_by_class
            .entry(inh.class_symbol_id.as_str())
            .or_default()
            .push((inh.base_expr.as_str(), base_sym));
        if let Some(b_sym) = base_sym {
            subclasses_by_base
                .entry(b_sym)
                .or_default()
                .push(inh.class_symbol_id.as_str());
        }
    }

    let mut load_refs_by_line: HashMap<usize, Vec<(&str, &str)>> = HashMap::new();
    for r in &workspace.refs {
        if r.ref_kind == "load"
            && let Some(ref to_sym) = r.to_symbol_id
        {
            load_refs_by_line
                .entry(r.line)
                .or_default()
                .push((r.from_symbol_id.as_str(), to_sym.as_str()));
        }
    }

    let mut rows_to_insert = EntrypointMap::new();
    let add_ep = |rows: &mut EntrypointMap, symbol_id: Option<&str>, pack: &str, reason: String| {
        if let Some(sid) = symbol_id
            && symbols.contains_key(sid)
        {
            rows.entry((sid.to_owned(), pack.to_owned()))
                .or_insert(reason);
        }
    };

    // 1. FastAPI pack
    if requested_set.contains("fastapi") {
        let known_routers: BTreeSet<&str> = workspace
            .routers
            .iter()
            .map(|r| r.router_id.as_str())
            .collect();
        let mut fastapi_roots: BTreeSet<&str> = BTreeSet::new();
        for dec in &workspace.decorators {
            let sid = dec.target_symbol_id.as_str();
            if let Some(attr) = dec.attr_name.as_deref()
                && is_fastapi_decorator_attr(attr)
                && (matches!(dec.root_name.as_str(), "router" | "app")
                    || dec.root_name.ends_with("_router")
                    || dec
                        .receiver_router_id
                        .as_deref()
                        .is_some_and(|rid| known_routers.contains(rid)))
            {
                add_ep(
                    &mut rows_to_insert,
                    Some(sid),
                    "fastapi",
                    format!("FastAPI decorator @{}.{attr}", dec.root_name),
                );
                fastapi_roots.insert(sid);
                for dep_sym in &dec.dependency_symbol_ids {
                    add_ep(
                        &mut rows_to_insert,
                        Some(dep_sym.as_str()),
                        "fastapi",
                        "FastAPI router dependency".to_owned(),
                    );
                }
            }
        }

        for router in &workspace.routers {
            for dep_sym in &router.dependency_symbol_ids {
                add_ep(
                    &mut rows_to_insert,
                    Some(dep_sym.as_str()),
                    "fastapi",
                    "FastAPI router dependency".to_owned(),
                );
            }
        }

        // FastAPI(lifespan=...)
        for cs in &workspace.call_sites {
            if cs.raw_expr == "FastAPI"
                || cs
                    .to_symbol_id
                    .as_deref()
                    .is_some_and(|s| s.ends_with(":FastAPI"))
            {
                let kwargs: Value = serde_json::from_str(&cs.kwargs_json).unwrap_or(Value::Null);
                if let Some(lifespan_info) = kwargs.get("lifespan")
                    && lifespan_info.get("kind").and_then(Value::as_str) == Some("name")
                {
                    let target_name = lifespan_info
                        .get("expr")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let suffix = format!(":{target_name}");
                    let mut matched_sym: Option<String> =
                        load_refs_by_line.get(&cs.line).and_then(|list| {
                            list.iter()
                                .find(|(_, t_id)| t_id.ends_with(&suffix))
                                .map(|(_, t_id)| (*t_id).to_owned())
                        });
                    if matched_sym.is_none() {
                        let cand = format!("{}:{target_name}", cs.from_module_id);
                        if symbols.contains_key(cand.as_str()) {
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
        for param in &workspace.parameters {
            let sym_id = param.symbol_id.as_str();
            if fastapi_roots.contains(sym_id)
                && param
                    .default_expr
                    .as_deref()
                    .is_some_and(|e| e.contains("Depends"))
            {
                if let Some(ref dc) = param.default_call_symbol_id {
                    add_ep(
                        &mut rows_to_insert,
                        Some(dc.as_str()),
                        "fastapi",
                        "FastAPI Depends() provider".to_owned(),
                    );
                }
                if let Some(line_refs) = load_refs_by_line.get(&param.line) {
                    for &(fs, t_id) in line_refs {
                        if fs == sym_id && param.default_call_symbol_id.as_deref() != Some(t_id) {
                            add_ep(
                                &mut rows_to_insert,
                                Some(t_id),
                                "fastapi",
                                "FastAPI Depends() target".to_owned(),
                            );
                        }
                    }
                }
            }
        }
    }

    // 2. pytest pack
    if requested_set.contains("pytest") {
        for (&sid, sym) in &symbols {
            if matches!(sym.kind.as_str(), "function" | "async_function")
                && sym.name.starts_with("test_")
            {
                add_ep(
                    &mut rows_to_insert,
                    Some(sid),
                    "pytest",
                    "pytest test function".to_owned(),
                );
            } else if sym.kind == "class" && sym.name.starts_with("Test") {
                add_ep(
                    &mut rows_to_insert,
                    Some(sid),
                    "pytest",
                    "pytest test class".to_owned(),
                );
                if let Some(children) = children_by_parent.get(sid) {
                    for &child_id in children {
                        if let Some(child) = symbols.get(child_id)
                            && (child.name.starts_with("test_")
                                || child.name.starts_with("setup_")
                                || child.name.starts_with("teardown_"))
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
            } else if (sym.module_id == "conftest" || sym.module_id.ends_with(".conftest"))
                && sym.name.starts_with("pytest_")
            {
                add_ep(
                    &mut rows_to_insert,
                    Some(sid),
                    "pytest",
                    "pytest conftest hook".to_owned(),
                );
            } else if decs_by_sym.get(sid).is_some_and(|decs| {
                decs.iter().any(|&(root_name, attr_name)| {
                    root_name == "fixture" || attr_name == Some("fixture") || root_name == "mark"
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
        let mut pydantic_queue: VecDeque<&str> = VecDeque::new();
        let mut seen_models: BTreeSet<&str> = BTreeSet::new();
        for (&cls_id, bases) in &bases_by_class {
            if bases.iter().any(|&(b_expr, b_sym)| {
                b_expr.ends_with("BaseModel") || b_sym.is_some_and(|s| s.ends_with(":BaseModel"))
            }) {
                add_ep(
                    &mut rows_to_insert,
                    Some(cls_id),
                    "pydantic",
                    "Pydantic BaseModel subclass".to_owned(),
                );
                seen_models.insert(cls_id);
                pydantic_queue.push_back(cls_id);
            }
        }
        while let Some(cur) = pydantic_queue.pop_front() {
            if let Some(subs) = subclasses_by_base.get(cur) {
                for &sub in subs {
                    if seen_models.insert(sub) {
                        add_ep(
                            &mut rows_to_insert,
                            Some(sub),
                            "pydantic",
                            "Transitive Pydantic BaseModel subclass".to_owned(),
                        );
                        pydantic_queue.push_back(sub);
                    }
                }
            }
        }
        for &sid in symbols.keys() {
            if let Some(decs) = decs_by_sym.get(sid) {
                for &(root_name, attr_name) in decs {
                    if is_pydantic_validator_name(root_name)
                        || attr_name.is_some_and(is_pydantic_validator_name)
                    {
                        let label = attr_name.unwrap_or(root_name);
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
        for &mod_id in &main_guard_mods {
            add_ep(
                &mut rows_to_insert,
                Some(mod_id),
                "cli-main",
                "if __name__ == '__main__' guard".to_owned(),
            );
        }
        for &sid in symbols.keys() {
            if let Some(decs) = decs_by_sym.get(sid) {
                for &(root_name, attr_name) in decs {
                    if attr_name.is_some_and(is_cli_decorator_attr)
                        || matches!(root_name, "command" | "group")
                    {
                        let suffix = attr_name.map_or_else(String::new, |a| format!(".{a}"));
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
            && let Ok(doc) = text.parse::<toml::Table>()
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

    rows_to_insert
}

/// Detect framework and project entry points and update `store` (and SQLite if materialized).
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

    let detected = detect_entrypoints(store.workspace_or_load()?, root, Some(&requested));
    store.update_entrypoints(&requested, detected)
}
