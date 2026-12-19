use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

use crate::models::{
    RawDynamicEscape, RawImport, RawModuleFacts, RawSymbol, ResolvedCallSite, ResolvedDecorator,
    ResolvedImport, ResolvedInherit, ResolvedModule, ResolvedParameter, ResolvedReexport,
    ResolvedRef, ResolvedRouter, ResolvedWorkspace,
};

#[derive(Debug, Clone, PartialEq, Eq)]
struct Binding {
    to_module_id: String,
    imported_name: Option<String>,
    is_internal: bool,
}

fn format_external_symbol(module_id: &str, member: Option<&str>) -> String {
    match member {
        Some(m) if !m.is_empty() => format!("{module_id}:{m}"),
        _ => module_id.to_owned(),
    }
}

fn join_submodule(parent: &str, member: &str) -> String {
    if parent.is_empty() {
        member.to_owned()
    } else {
        format!("{parent}.{member}")
    }
}

struct WorkspaceIndex<'a> {
    internal_module_ids: BTreeSet<&'a str>,
    internal_prefixes: BTreeSet<String>,
    symbol_by_id: HashMap<&'a str, &'a RawSymbol>,
    module_defs: HashMap<&'a str, HashMap<&'a str, &'a str>>,
    class_members: HashMap<&'a str, HashMap<&'a str, &'a str>>,
    module_bindings: HashMap<&'a str, HashMap<&'a str, Binding>>,
    scope_bindings: HashMap<&'a str, HashMap<&'a str, Binding>>,
    class_bases: HashMap<String, Vec<String>>,
}

impl<'a> WorkspaceIndex<'a> {
    fn resolve_member(
        &self,
        mod_id: &str,
        member_name: &str,
        visiting: &mut BTreeSet<(String, String)>,
    ) -> (Option<String>, bool) {
        let visit_key = (mod_id.to_owned(), member_name.to_owned());
        if visiting.contains(&visit_key) {
            return (None, self.internal_module_ids.contains(mod_id));
        }
        visiting.insert(visit_key.clone());

        let result = self.resolve_member_inner(mod_id, member_name, visiting);
        visiting.remove(&visit_key);
        result
    }

    fn resolve_member_inner(
        &self,
        mod_id: &str,
        member_name: &str,
        visiting: &mut BTreeSet<(String, String)>,
    ) -> (Option<String>, bool) {
        // 1. Direct definition inside `mod_id` takes precedence over same-named submodules.
        if self.internal_module_ids.contains(mod_id)
            && let Some(defs) = self.module_defs.get(mod_id)
            && let Some(&direct) = defs.get(member_name)
        {
            return (Some(direct.to_owned()), true);
        }

        // 2. Submodule check (works even if parent is a PEP 420 namespace package).
        let sub_mod = join_submodule(mod_id, member_name);
        if self.internal_module_ids.contains(sub_mod.as_str()) {
            return (Some(sub_mod), true);
        }

        if !self.internal_module_ids.contains(mod_id) {
            return (
                Some(format_external_symbol(mod_id, Some(member_name))),
                false,
            );
        }

        // 3. Module-level import / re-export inside `mod_id`.
        if let Some(bindings) = self.module_bindings.get(mod_id)
            && let Some(binding) = bindings.get(member_name)
        {
            return match &binding.imported_name {
                None => (
                    Some(binding.to_module_id.clone()),
                    self.internal_module_ids
                        .contains(binding.to_module_id.as_str()),
                ),
                Some(imp_name) => self.resolve_member(&binding.to_module_id, imp_name, visiting),
            };
        }

        (None, true)
    }

    fn resolve_binding_target(&self, binding: &Binding) -> (Option<String>, bool, &'static str) {
        match &binding.imported_name {
            None => {
                let kind = if binding.is_internal
                    || self.internal_prefixes.contains(&binding.to_module_id)
                {
                    "module"
                } else {
                    "external_module"
                };
                (
                    Some(binding.to_module_id.clone()),
                    binding.is_internal,
                    kind,
                )
            }
            Some(imp_name) => {
                let mut visiting = BTreeSet::new();
                let (target, target_internal) =
                    self.resolve_member(&binding.to_module_id, imp_name, &mut visiting);
                if let Some(t) = target {
                    if self.internal_module_ids.contains(t.as_str()) {
                        return (Some(t), true, "module");
                    }
                    let kind = if target_internal {
                        "symbol"
                    } else {
                        "external_symbol"
                    };
                    (Some(t), target_internal, kind)
                } else {
                    (None, false, "unresolved")
                }
            }
        }
    }

    fn resolve_root(
        &self,
        module_id: &str,
        scope_symbol_id: &str,
        root_name: &str,
    ) -> (Option<String>, bool, &'static str) {
        // 1. Enclosing function/method-local imports (walk up nested scopes).
        let mut cur_scope: Option<&str> = Some(scope_symbol_id);
        while let Some(scope_id) = cur_scope {
            if scope_id == module_id {
                break;
            }
            if let Some(local_map) = self.scope_bindings.get(scope_id)
                && let Some(local_imp) = local_map.get(root_name)
            {
                let res = self.resolve_binding_target(local_imp);
                if res.0.is_some() {
                    return res;
                }
            }
            cur_scope = self
                .symbol_by_id
                .get(scope_id)
                .and_then(|sym| sym.parent_symbol_id.as_deref());
        }

        // 2. Module-level definition in the current module.
        if let Some(defs) = self.module_defs.get(module_id)
            && let Some(&mod_def) = defs.get(root_name)
        {
            return (Some(mod_def.to_owned()), true, "symbol");
        }

        // 3. Module-level import in the current module.
        if let Some(bindings) = self.module_bindings.get(module_id)
            && let Some(mod_imp) = bindings.get(root_name)
        {
            let res = self.resolve_binding_target(mod_imp);
            if res.0.is_some() {
                return res;
            }
        }

        (None, false, "unresolved")
    }

    fn resolve_class_member(&self, class_sym_id: &str, attr: &str) -> Option<&'a str> {
        let mut visited = BTreeSet::new();
        let mut queue = VecDeque::new();
        queue.push_back(class_sym_id.to_owned());

        while let Some(cur) = queue.pop_front() {
            if !visited.insert(cur.clone()) {
                continue;
            }
            if let Some(members) = self.class_members.get(cur.as_str())
                && let Some(&member) = members.get(attr)
            {
                return Some(member);
            }
            if let Some(bases) = self.class_bases.get(&cur) {
                for base_id in bases {
                    if !visited.contains(base_id) {
                        queue.push_back(base_id.clone());
                    }
                }
            }
        }
        None
    }

    fn resolve_dotted(
        &self,
        module_id: &str,
        scope_symbol_id: &str,
        dotted_expr: Option<&str>,
        is_local_root: bool,
    ) -> (Option<String>, &'static str) {
        let Some(expr) = dotted_expr else {
            return (
                None,
                if is_local_root {
                    "dynamic"
                } else {
                    "unresolved"
                },
            );
        };
        if expr.is_empty() {
            return (
                None,
                if is_local_root {
                    "dynamic"
                } else {
                    "unresolved"
                },
            );
        }

        let parts: Vec<&str> = expr.split('.').collect();
        let root = parts[0];

        // Handle self.<member> / cls.<member> inside a method.
        if matches!(root, "self" | "cls")
            && parts.len() >= 2
            && let Some(scope_sym) = self.symbol_by_id.get(scope_symbol_id)
            && scope_sym.kind == "method"
            && let Some(parent_id) = scope_sym.parent_symbol_id.as_deref()
        {
            if let Some(member) = self.resolve_class_member(parent_id, parts[1]) {
                if parts.len() == 2 {
                    return (Some(member.to_owned()), "resolved");
                }
                let mut cur = member;
                for &attr in &parts[2..] {
                    if let Some(cur_sym) = self.symbol_by_id.get(cur)
                        && cur_sym.kind == "class"
                        && let Some(nxt) = self.resolve_class_member(cur, attr)
                    {
                        cur = nxt;
                        continue;
                    }
                    return (None, "unresolved");
                }
                return (Some(cur.to_owned()), "resolved");
            }
            return (None, "dynamic");
        }

        if is_local_root {
            return (None, "dynamic");
        }

        let (resolved_root, mut is_internal, mut kind) =
            self.resolve_root(module_id, scope_symbol_id, root);
        let Some(mut cur_id) = resolved_root else {
            return (None, "unresolved");
        };
        if kind == "unresolved" {
            return (None, "unresolved");
        }

        if parts.len() == 1 {
            return (
                Some(cur_id),
                if is_internal { "resolved" } else { "external" },
            );
        }

        for (idx, &attr) in parts.iter().enumerate().skip(1) {
            match kind {
                "module" => {
                    let sub_candidate = format!("{cur_id}.{attr}");
                    if !self.internal_module_ids.contains(cur_id.as_str())
                        && self.internal_prefixes.contains(&sub_candidate)
                    {
                        cur_id = sub_candidate;
                        is_internal = false;
                        kind = "module";
                        continue;
                    }
                    let mut visiting = BTreeSet::new();
                    let (nxt_opt, nxt_internal) = self.resolve_member(&cur_id, attr, &mut visiting);
                    let Some(nxt) = nxt_opt else {
                        return (None, "unresolved");
                    };
                    is_internal = nxt_internal;
                    if self.internal_module_ids.contains(nxt.as_str()) {
                        kind = "module";
                    } else if nxt_internal {
                        kind = "symbol";
                    } else {
                        kind = "external_symbol";
                    }
                    cur_id = nxt;
                }
                "external_module" => {
                    let sub_candidate = format!("{cur_id}.{attr}");
                    if self.internal_module_ids.contains(sub_candidate.as_str()) {
                        cur_id = sub_candidate;
                        is_internal = true;
                        kind = "module";
                    } else {
                        let remaining = parts[idx..].join(".");
                        return (
                            Some(format_external_symbol(&cur_id, Some(&remaining))),
                            "external",
                        );
                    }
                }
                "external_symbol" => {
                    let remaining = parts[idx..].join(".");
                    return (Some(format!("{cur_id}.{remaining}")), "external");
                }
                "symbol" => {
                    if let Some(cur_sym) = self.symbol_by_id.get(cur_id.as_str())
                        && cur_sym.kind == "class"
                        && let Some(nxt) = self.resolve_class_member(&cur_id, attr)
                    {
                        nxt.clone_into(&mut cur_id);
                        continue;
                    }
                    return (None, "unresolved");
                }
                _ => return (None, "unresolved"),
            }
        }

        (
            Some(cur_id),
            if is_internal { "resolved" } else { "external" },
        )
    }

    fn resolve_router_id(
        &self,
        module_id: &str,
        scope_id: &str,
        expr: &str,
        is_local: bool,
        known_local_routers: &BTreeSet<String>,
    ) -> String {
        if is_local {
            let mut cur = Some(scope_id);
            while let Some(sid) = cur {
                let cand = format!("{sid}::{expr}");
                if known_local_routers.contains(&cand) {
                    return cand;
                }
                cur = self
                    .symbol_by_id
                    .get(sid)
                    .and_then(|sym| sym.parent_symbol_id.as_deref());
            }
            return format!("{scope_id}::{expr}");
        }
        let (resolved_opt, status) = self.resolve_dotted(module_id, scope_id, Some(expr), false);
        if matches!(status, "resolved" | "external")
            && let Some(sym_id) = resolved_opt
        {
            return sym_id;
        }
        format!("{module_id}::{expr}")
    }
}

#[derive(Default)]
struct RouterAccum {
    has_dependencies: bool,
    dependency_symbol_ids: BTreeSet<String>,
    dependency_exprs: BTreeSet<String>,
}

fn canonicalize_router(mut id: String, aliases: &HashMap<String, String>) -> String {
    let mut visited = BTreeSet::new();
    while visited.insert(id.clone())
        && let Some(next) = aliases.get(&id)
    {
        id.clone_from(next);
    }
    id
}

fn resolve_dependency_exprs(
    index: &WorkspaceIndex<'_>,
    module_id: &str,
    scope_id: &str,
    exprs: &[String],
) -> (Vec<String>, Vec<String>) {
    let mut sym_ids = Vec::new();
    let mut raw_exprs = Vec::new();
    for expr in exprs {
        let (resolved_opt, status) = index.resolve_dotted(module_id, scope_id, Some(expr), false);
        if matches!(status, "resolved" | "external")
            && let Some(sym_id) = resolved_opt
        {
            sym_ids.push(sym_id);
        } else if scope_id != module_id {
            let nested_cand = format!("{scope_id}.{expr}");
            if index.symbol_by_id.contains_key(nested_cand.as_str()) {
                sym_ids.push(nested_cand);
            } else {
                raw_exprs.push(expr.clone());
            }
        } else {
            raw_exprs.push(expr.clone());
        }
    }
    (sym_ids, raw_exprs)
}

fn make_binding(imp: &RawImport, internal_module_ids: &BTreeSet<&str>) -> Binding {
    if imp.imported_name.is_none() {
        let first_seg = imp.to_module_id.split('.').next().unwrap_or("");
        let is_bare_prefix = imp.alias == first_seg && imp.to_module_id.contains('.');
        let bound_mod = if is_bare_prefix {
            imp.alias.clone()
        } else {
            imp.to_module_id.clone()
        };
        let is_internal = internal_module_ids.contains(bound_mod.as_str());
        Binding {
            to_module_id: bound_mod,
            imported_name: None,
            is_internal,
        }
    } else {
        let is_internal = internal_module_ids.contains(imp.to_module_id.as_str());
        Binding {
            to_module_id: imp.to_module_id.clone(),
            imported_name: imp.imported_name.clone(),
            is_internal,
        }
    }
}

/// Link per-file Pass 1 facts across the entire workspace.
pub fn resolve_workspace(raw_modules: &[RawModuleFacts]) -> ResolvedWorkspace {
    let internal_module_ids: BTreeSet<&str> =
        raw_modules.iter().map(|m| m.module_id.as_str()).collect();
    let mut internal_prefixes = BTreeSet::new();
    for &mid in &internal_module_ids {
        let parts: Vec<&str> = mid.split('.').collect();
        for i in 1..parts.len() {
            internal_prefixes.insert(parts[..i].join("."));
        }
    }

    let mut symbol_by_id: HashMap<&str, &RawSymbol> = HashMap::new();
    let mut module_defs: HashMap<&str, HashMap<&str, &str>> = internal_module_ids
        .iter()
        .map(|&mid| (mid, HashMap::new()))
        .collect();
    let mut class_members: HashMap<&str, HashMap<&str, &str>> = HashMap::new();

    let mut all_symbols: Vec<RawSymbol> = Vec::new();
    let mut all_dynamic_escapes: Vec<RawDynamicEscape> = Vec::new();

    for mod_facts in raw_modules {
        all_dynamic_escapes.extend(mod_facts.dynamic_escapes.iter().cloned());
        for sym in &mod_facts.symbols {
            symbol_by_id.insert(sym.id.as_str(), sym);
            all_symbols.push(sym.clone());
            if sym.is_top_level
                && let Some(defs) = module_defs.get_mut(mod_facts.module_id.as_str())
            {
                let existing = defs.get(sym.name.as_str()).copied();
                if existing.is_none_or(|prev| prev.contains('#') && !sym.id.contains('#')) {
                    defs.insert(sym.name.as_str(), sym.id.as_str());
                }
            }
        }
    }

    for mod_facts in raw_modules {
        for sym in &mod_facts.symbols {
            if let Some(parent_id) = sym.parent_symbol_id.as_deref()
                && let Some(&parent_sym) = symbol_by_id.get(parent_id)
                && parent_sym.kind == "class"
            {
                let members = class_members.entry(parent_sym.id.as_str()).or_default();
                let existing = members.get(sym.name.as_str()).copied();
                if existing.is_none_or(|prev| prev.contains('#') && !sym.id.contains('#')) {
                    members.insert(sym.name.as_str(), sym.id.as_str());
                }
            }
        }
    }

    let mut module_bindings: HashMap<&str, HashMap<&str, Binding>> = internal_module_ids
        .iter()
        .map(|&mid| (mid, HashMap::new()))
        .collect();
    let mut scope_bindings: HashMap<&str, HashMap<&str, Binding>> = HashMap::new();

    for mod_facts in raw_modules {
        for imp in &mod_facts.imports {
            if imp.alias == "*" {
                continue;
            }
            let binding = make_binding(imp, &internal_module_ids);
            if let Some(scope_sym) = imp.in_symbol_id.as_deref() {
                scope_bindings
                    .entry(scope_sym)
                    .or_default()
                    .insert(imp.alias.as_str(), binding);
            } else if let Some(mod_map) = module_bindings.get_mut(mod_facts.module_id.as_str()) {
                let prev_exists = mod_map.contains_key(imp.alias.as_str());
                if !prev_exists || !imp.is_type_checking {
                    mod_map.insert(imp.alias.as_str(), binding);
                }
            }
        }
    }

    let mut index = WorkspaceIndex {
        internal_module_ids,
        internal_prefixes,
        symbol_by_id,
        module_defs,
        class_members,
        module_bindings,
        scope_bindings,
        class_bases: HashMap::new(),
    };

    // Resolve imports and re-exports.
    let mut resolved_imports = Vec::new();
    let mut resolved_reexports = Vec::new();

    for mod_facts in raw_modules {
        let explicit_all_set: BTreeSet<&str> = mod_facts
            .explicit_all_names
            .iter()
            .map(String::as_str)
            .collect();

        for imp in &mod_facts.imports {
            let mut is_internal = index
                .internal_module_ids
                .contains(imp.to_module_id.as_str());
            let mut resolved_to_module_id = imp.to_module_id.clone();
            let mut resolved_imported_name = imp.imported_name.clone();
            let target_sym_id: Option<String> = match imp.imported_name.as_deref() {
                Some("*") | None => Some(imp.to_module_id.clone()),
                Some(imp_name) => {
                    let mut visiting = BTreeSet::new();
                    let (resolved_target, target_is_internal) =
                        index.resolve_member(&imp.to_module_id, imp_name, &mut visiting);
                    if target_is_internal {
                        is_internal = true;
                    }
                    if let Some(ref rt) = resolved_target
                        && index.internal_module_ids.contains(rt.as_str())
                    {
                        let sub_mod = join_submodule(&imp.to_module_id, imp_name);
                        if rt == &sub_mod {
                            resolved_to_module_id = sub_mod;
                            resolved_imported_name = None;
                        }
                    }
                    resolved_target
                }
            };

            resolved_imports.push(ResolvedImport {
                from_module_id: imp.from_module_id.clone(),
                to_module_id: resolved_to_module_id,
                imported_name: resolved_imported_name,
                alias: imp.alias.clone(),
                target_symbol_id: target_sym_id.clone(),
                is_internal,
                is_type_checking: imp.is_type_checking,
                is_lazy: imp.is_lazy,
                in_symbol_id: imp.in_symbol_id.clone(),
                line: imp.line,
                col: imp.col,
            });

            let is_reexport_candidate = imp.in_symbol_id.is_none()
                && !imp.is_type_checking
                && imp.imported_name.as_deref().is_some_and(|n| n != "*")
                && (mod_facts.is_package
                    || explicit_all_set.contains(imp.alias.as_str())
                    || imp.is_redundant_alias);

            if is_reexport_candidate && let Some(tgt_id) = target_sym_id {
                resolved_reexports.push(ResolvedReexport {
                    exporting_module_id: mod_facts.module_id.clone(),
                    exported_name: imp.alias.clone(),
                    target_symbol_id: tgt_id,
                    is_in_all: explicit_all_set.contains(imp.alias.as_str()),
                    line: imp.line,
                    col: imp.col,
                });
            }
        }
    }

    // Pass 2a: resolve inheritance edges first so method lookup traverses bases.
    let mut class_bases_tmp: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut resolved_inherits = Vec::new();
    for mod_facts in raw_modules {
        for inh in &mod_facts.inherits {
            let eval_scope = index
                .symbol_by_id
                .get(inh.class_symbol_id.as_str())
                .and_then(|sym| sym.parent_symbol_id.as_deref())
                .unwrap_or(mod_facts.module_id.as_str());
            let (base_opt, status) = index.resolve_dotted(
                &mod_facts.module_id,
                eval_scope,
                Some(&inh.base_expr),
                false,
            );
            let base_symbol_id = if matches!(status, "resolved" | "external") {
                if status == "resolved"
                    && let Some(ref b_id) = base_opt
                {
                    class_bases_tmp
                        .entry(inh.class_symbol_id.clone())
                        .or_default()
                        .push(b_id.clone());
                }
                base_opt
            } else {
                None
            };
            resolved_inherits.push(ResolvedInherit {
                class_symbol_id: inh.class_symbol_id.clone(),
                base_expr: inh.base_expr.clone(),
                base_symbol_id,
                position: inh.position,
                line: inh.line,
                col: inh.col,
            });
        }
    }
    index.class_bases = class_bases_tmp.into_iter().collect();

    // Pass 2b: resolve router constructors, aliases, and include_router mount edges.
    let mut known_local_routers: BTreeSet<String> = BTreeSet::new();
    let mut ctor_router_ids: BTreeSet<String> = BTreeSet::new();
    for mod_facts in raw_modules {
        for ctor in &mod_facts.router_constructors {
            if ctor.target_is_local {
                known_local_routers
                    .insert(format!("{}::{}", ctor.scope_symbol_id, ctor.target_expr));
            }
        }
        for mnt in &mod_facts.router_mounts {
            if mnt.parent_is_local {
                known_local_routers.insert(format!("{}::{}", mnt.scope_symbol_id, mnt.parent_expr));
            }
            if mnt.child_is_local {
                known_local_routers.insert(format!("{}::{}", mnt.scope_symbol_id, mnt.child_expr));
            }
        }
    }
    for mod_facts in raw_modules {
        for ctor in &mod_facts.router_constructors {
            let rid = index.resolve_router_id(
                &ctor.module_id,
                &ctor.scope_symbol_id,
                &ctor.target_expr,
                ctor.target_is_local,
                &known_local_routers,
            );
            ctor_router_ids.insert(rid);
        }
    }

    let mut router_aliases: HashMap<String, String> = HashMap::new();
    for mod_facts in raw_modules {
        for al in &mod_facts.router_aliases {
            let alias_id = index.resolve_router_id(
                &al.module_id,
                &al.scope_symbol_id,
                &al.target_expr,
                al.target_is_local,
                &known_local_routers,
            );
            if ctor_router_ids.contains(&alias_id) {
                continue;
            }
            let source_id = index.resolve_router_id(
                &al.module_id,
                &al.scope_symbol_id,
                &al.source_expr,
                al.source_is_local,
                &known_local_routers,
            );
            if alias_id != source_id {
                router_aliases.insert(alias_id, source_id);
            }
        }
    }

    let mut router_states: BTreeMap<String, RouterAccum> = BTreeMap::new();
    for mod_facts in raw_modules {
        for ctor in &mod_facts.router_constructors {
            let raw_rid = index.resolve_router_id(
                &ctor.module_id,
                &ctor.scope_symbol_id,
                &ctor.target_expr,
                ctor.target_is_local,
                &known_local_routers,
            );
            let rid = canonicalize_router(raw_rid, &router_aliases);
            let (dep_syms, dep_raw) = resolve_dependency_exprs(
                &index,
                &ctor.module_id,
                &ctor.scope_symbol_id,
                &ctor.dependency_exprs,
            );
            let entry = router_states.entry(rid).or_default();
            if ctor.has_dependencies {
                entry.has_dependencies = true;
            }
            entry.dependency_symbol_ids.extend(dep_syms);
            entry.dependency_exprs.extend(dep_raw);
        }
    }

    let mut mount_edges: Vec<(String, String)> = Vec::new();
    for mod_facts in raw_modules {
        for mnt in &mod_facts.router_mounts {
            let parent_id = canonicalize_router(
                index.resolve_router_id(
                    &mnt.module_id,
                    &mnt.scope_symbol_id,
                    &mnt.parent_expr,
                    mnt.parent_is_local,
                    &known_local_routers,
                ),
                &router_aliases,
            );
            let child_id = canonicalize_router(
                index.resolve_router_id(
                    &mnt.module_id,
                    &mnt.scope_symbol_id,
                    &mnt.child_expr,
                    mnt.child_is_local,
                    &known_local_routers,
                ),
                &router_aliases,
            );
            let (dep_syms, dep_raw) = resolve_dependency_exprs(
                &index,
                &mnt.module_id,
                &mnt.scope_symbol_id,
                &mnt.dependency_exprs,
            );
            router_states.entry(parent_id.clone()).or_default();
            let child_entry = router_states.entry(child_id.clone()).or_default();
            if mnt.has_dependencies {
                child_entry.has_dependencies = true;
            }
            child_entry.dependency_symbol_ids.extend(dep_syms);
            child_entry.dependency_exprs.extend(dep_raw);
            if parent_id != child_id {
                mount_edges.push((parent_id, child_id));
            }
        }
    }

    loop {
        let mut changed = false;
        for (parent_id, child_id) in &mount_edges {
            let (p_has, p_syms, p_exprs) = {
                let p = &router_states[parent_id];
                (
                    p.has_dependencies,
                    p.dependency_symbol_ids.clone(),
                    p.dependency_exprs.clone(),
                )
            };
            if !p_has && p_syms.is_empty() && p_exprs.is_empty() {
                continue;
            }
            let child = router_states
                .get_mut(child_id)
                .expect("invariant: child router inserted before propagation");
            if p_has && !child.has_dependencies {
                child.has_dependencies = true;
                changed = true;
            }
            for s in p_syms {
                if child.dependency_symbol_ids.insert(s) {
                    changed = true;
                }
            }
            for e in p_exprs {
                if child.dependency_exprs.insert(e) {
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }

    let resolved_routers: Vec<ResolvedRouter> = router_states
        .iter()
        .map(|(router_id, state)| ResolvedRouter {
            router_id: router_id.clone(),
            has_dependencies: state.has_dependencies,
            dependency_symbol_ids: state.dependency_symbol_ids.iter().cloned().collect(),
            dependency_exprs: state.dependency_exprs.iter().cloned().collect(),
        })
        .collect();

    // Pass 2c: resolve decorators, parameters, refs, and call sites.
    let mut resolved_decorators = Vec::new();
    let mut resolved_parameters = Vec::new();
    let mut resolved_refs = Vec::new();
    let mut resolved_call_sites = Vec::new();

    for mod_facts in raw_modules {
        for dec in &mod_facts.decorators {
            let eval_scope = index
                .symbol_by_id
                .get(dec.target_symbol_id.as_str())
                .and_then(|sym| sym.parent_symbol_id.as_deref())
                .unwrap_or(mod_facts.module_id.as_str());
            let (dec_id, status) = index.resolve_dotted(
                &mod_facts.module_id,
                eval_scope,
                dec.target_expr.as_deref(),
                false,
            );
            let receiver_router_id = dec.receiver_expr.as_deref().and_then(|recv_expr| {
                let raw_id = index.resolve_router_id(
                    &mod_facts.module_id,
                    eval_scope,
                    recv_expr,
                    dec.receiver_is_local,
                    &known_local_routers,
                );
                let canon = canonicalize_router(raw_id, &router_aliases);
                router_states.contains_key(&canon).then_some(canon)
            });
            let (dependency_symbol_ids, _) = resolve_dependency_exprs(
                &index,
                &mod_facts.module_id,
                eval_scope,
                &dec.dependency_exprs,
            );
            resolved_decorators.push(ResolvedDecorator {
                target_symbol_id: dec.target_symbol_id.clone(),
                decorator_expr: dec.decorator_expr.clone(),
                resolved_symbol_id: if matches!(status, "resolved" | "external") {
                    dec_id
                } else {
                    None
                },
                root_name: dec.root_name.clone(),
                attr_name: dec.attr_name.clone(),
                is_call: dec.is_call,
                arg_summary_json: dec.arg_summary_json.clone(),
                line: dec.line,
                col: dec.col,
                receiver_router_id,
                has_dependencies: dec.has_dependencies,
                dependency_symbol_ids,
            });
        }

        for param in &mod_facts.parameters {
            let eval_scope = index
                .symbol_by_id
                .get(param.symbol_id.as_str())
                .and_then(|sym| sym.parent_symbol_id.as_deref())
                .unwrap_or(mod_facts.module_id.as_str());
            let (ann_id, ann_status) = index.resolve_dotted(
                &mod_facts.module_id,
                eval_scope,
                param.primary_annotation_expr.as_deref(),
                false,
            );
            let (def_call_id, def_status) = index.resolve_dotted(
                &mod_facts.module_id,
                eval_scope,
                param.default_call_expr.as_deref(),
                false,
            );
            resolved_parameters.push(ResolvedParameter {
                symbol_id: param.symbol_id.clone(),
                name: param.name.clone(),
                position: param.position,
                kind: param.kind.clone(),
                annotation_expr: param.annotation_expr.clone(),
                annotation_symbol_id: if matches!(ann_status, "resolved" | "external") {
                    ann_id
                } else {
                    None
                },
                default_expr: param.default_expr.clone(),
                default_call_symbol_id: if matches!(def_status, "resolved" | "external") {
                    def_call_id
                } else {
                    None
                },
                line: param.line,
                col: param.col,
            });
        }

        for r in &mod_facts.refs {
            let (target_id, status) = index.resolve_dotted(
                &mod_facts.module_id,
                &r.from_symbol_id,
                r.target_expr.as_deref(),
                r.is_local_root,
            );
            resolved_refs.push(ResolvedRef {
                from_module_id: r.from_module_id.clone(),
                from_symbol_id: r.from_symbol_id.clone(),
                to_symbol_id: target_id,
                raw_expr: r.raw_expr.clone(),
                ref_kind: r.ref_kind.clone(),
                resolution_status: status.to_owned(),
                line: r.line,
                col: r.col,
            });
        }

        for cs in &mod_facts.call_sites {
            let (target_id, _) = index.resolve_dotted(
                &mod_facts.module_id,
                &cs.from_symbol_id,
                cs.target_expr.as_deref(),
                cs.is_local_root,
            );
            resolved_call_sites.push(ResolvedCallSite {
                from_module_id: cs.from_module_id.clone(),
                from_symbol_id: cs.from_symbol_id.clone(),
                to_symbol_id: target_id,
                raw_expr: cs.raw_expr.clone(),
                arg_count: cs.arg_count,
                pos_args_json: cs.pos_args_json.clone(),
                kwargs_json: cs.kwargs_json.clone(),
                in_loop: cs.in_loop,
                in_async: cs.in_async,
                line: cs.line,
                col: cs.col,
            });
        }
    }

    let modules = raw_modules
        .iter()
        .map(|m| ResolvedModule {
            module_id: m.module_id.clone(),
            file_path: m.file_path.clone(),
            is_package: m.is_package,
            content_hash: m.content_hash.clone(),
            has_explicit_all: m.has_explicit_all,
            has_dynamic_all: m.has_dynamic_all,
            has_main_guard: m.has_main_guard,
        })
        .collect();

    ResolvedWorkspace {
        modules,
        symbols: all_symbols,
        imports: resolved_imports,
        reexports: resolved_reexports,
        inherits: resolved_inherits,
        decorators: resolved_decorators,
        parameters: resolved_parameters,
        refs: resolved_refs,
        call_sites: resolved_call_sites,
        dynamic_escapes: all_dynamic_escapes,
        routers: resolved_routers,
    }
}
