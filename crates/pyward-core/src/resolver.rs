use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

use crate::extractor::primary_annotation_from_str;
use crate::models::{
    RawDynamicEscape, RawImport, RawModuleFacts, RawSymbol, ResolvedCallSite, ResolvedDecorator,
    ResolvedImport, ResolvedInherit, ResolvedModule, ResolvedParameter, ResolvedReexport,
    ResolvedRef, ResolvedWorkspace, VarBindingKind,
};

#[derive(Debug, Clone, PartialEq, Eq)]
struct Binding {
    to_module_id: String,
    imported_name: Option<String>,
    is_internal: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct ReceiverType {
    symbol_id: String,
    is_internal: bool,
}

#[derive(Default)]
struct VarBindingAcc {
    ann_types: BTreeSet<ReceiverType>,
    has_ann_unknown: bool,
    param_types: BTreeSet<ReceiverType>,
    has_param_unknown: bool,
    ctor_types: BTreeSet<ReceiverType>,
    has_unknown_assign: bool,
}

impl VarBindingAcc {
    fn finalize(self) -> Option<ReceiverType> {
        if !self.ann_types.is_empty() || self.has_ann_unknown {
            if self.has_ann_unknown || self.ann_types.len() != 1 {
                return None;
            }
            let ann_rt = self.ann_types.into_iter().next()?;
            if self.ctor_types.iter().any(|c| c != &ann_rt)
                || self.param_types.iter().any(|p| p != &ann_rt)
            {
                return None;
            }
            return Some(ann_rt);
        }

        if !self.param_types.is_empty() || self.has_param_unknown {
            if self.has_param_unknown || self.param_types.len() != 1 || self.has_unknown_assign {
                return None;
            }
            let param_rt = self.param_types.into_iter().next()?;
            if self.ctor_types.iter().any(|c| c != &param_rt) {
                return None;
            }
            return Some(param_rt);
        }

        if self.has_unknown_assign || self.ctor_types.len() != 1 {
            return None;
        }
        self.ctor_types.into_iter().next()
    }
}

fn is_ignored_type_symbol(sym_id: &str) -> bool {
    matches!(
        sym_id,
        "typing:Any"
            | "typing_extensions:Any"
            | "typing:Self"
            | "typing_extensions:Self"
            | "typing:Never"
            | "typing_extensions:Never"
            | "typing:NoReturn"
            | "typing_extensions:NoReturn"
            | "typing:Literal"
            | "typing_extensions:Literal"
            | "typing:Final"
            | "typing_extensions:Final"
            | "typing:ClassVar"
            | "typing_extensions:ClassVar"
            | "typing:TypeVar"
            | "typing_extensions:TypeVar"
            | "typing:ParamSpec"
            | "typing_extensions:ParamSpec"
            | "typing:Concatenate"
            | "typing_extensions:Concatenate"
            | "typing:Union"
            | "typing:Optional"
            | "typing:Annotated"
            | "typing_extensions:Annotated"
            | "typing:Type"
            | "typing:Generic"
            | "typing:Protocol"
            | "typing_extensions:Protocol"
    )
}

fn is_external_constructor_symbol(sym_id: &str) -> bool {
    let Some((_, member)) = sym_id.split_once(':') else {
        return false;
    };
    let tail = member.rsplit('.').next().unwrap_or("");
    tail.starts_with(|c: char| c.is_ascii_uppercase())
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
    scope_var_types: HashMap<(String, String), Option<ReceiverType>>,
    symbol_var_types: HashMap<String, ReceiverType>,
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

    fn classify_annotation_target(&self, target_id: &str, status: &str) -> Option<ReceiverType> {
        if !matches!(status, "resolved" | "external") || is_ignored_type_symbol(target_id) {
            return None;
        }
        if status == "resolved" {
            return self
                .symbol_by_id
                .get(target_id)
                .filter(|sym| sym.kind == "class")
                .map(|_| ReceiverType {
                    symbol_id: target_id.to_owned(),
                    is_internal: true,
                });
        }
        if target_id.contains(':') {
            return Some(ReceiverType {
                symbol_id: target_id.to_owned(),
                is_internal: false,
            });
        }
        None
    }

    fn classify_constructor_target(&self, target_id: &str, status: &str) -> Option<ReceiverType> {
        if !matches!(status, "resolved" | "external") || is_ignored_type_symbol(target_id) {
            return None;
        }
        if status == "resolved" {
            return self
                .symbol_by_id
                .get(target_id)
                .filter(|sym| sym.kind == "class")
                .map(|_| ReceiverType {
                    symbol_id: target_id.to_owned(),
                    is_internal: true,
                });
        }
        if is_external_constructor_symbol(target_id) {
            return Some(ReceiverType {
                symbol_id: target_id.to_owned(),
                is_internal: false,
            });
        }
        None
    }

    fn resolve_with_context_target(&self, target_id: &str, status: &str) -> Option<ReceiverType> {
        let rt = self.classify_constructor_target(target_id, status)?;
        if !rt.is_internal {
            return Some(rt);
        }
        let enter_id = self
            .resolve_class_member(&rt.symbol_id, "__enter__")
            .or_else(|| self.resolve_class_member(&rt.symbol_id, "__aenter__"));
        let Some(enter_sym_id) = enter_id else {
            return Some(rt);
        };
        let enter_sym = self.symbol_by_id.get(enter_sym_id)?;
        let ret_expr = enter_sym.return_annotation_expr.as_deref()?;
        let primary = primary_annotation_from_str(ret_expr)?;
        if matches!(
            primary.as_str(),
            "Self" | "typing.Self" | "typing_extensions.Self"
        ) {
            return Some(rt);
        }
        let eval_scope = enter_sym
            .parent_symbol_id
            .as_deref()
            .unwrap_or(enter_sym.module_id.as_str());
        let (ret_target, ret_status) =
            self.resolve_dotted(&enter_sym.module_id, eval_scope, Some(&primary), false);
        let ret_id = ret_target?;
        if ret_id == rt.symbol_id {
            return Some(rt);
        }
        self.classify_annotation_target(&ret_id, ret_status)
    }

    fn resolve_class_attr_type(&self, class_sym_id: &str, attr: &str) -> Option<ReceiverType> {
        let mut visited = BTreeSet::new();
        let mut queue = VecDeque::new();
        queue.push_back(class_sym_id.to_owned());

        while let Some(cur) = queue.pop_front() {
            if !visited.insert(cur.clone()) {
                continue;
            }
            if let Some(entry) = self.scope_var_types.get(&(cur.clone(), attr.to_owned())) {
                return entry.clone();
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

    fn resolve_receiver_var(
        &self,
        module_id: &str,
        scope_symbol_id: &str,
        root: &str,
    ) -> Option<ReceiverType> {
        let mut cur_scope: Option<&str> = Some(scope_symbol_id);
        while let Some(scope_id) = cur_scope {
            if scope_id == module_id {
                break;
            }
            if self
                .scope_bindings
                .get(scope_id)
                .is_some_and(|local_map| local_map.contains_key(root))
            {
                return None;
            }
            let is_class_scope = self
                .symbol_by_id
                .get(scope_id)
                .is_some_and(|sym| sym.kind == "class");
            if !is_class_scope
                && let Some(entry) = self
                    .scope_var_types
                    .get(&(scope_id.to_owned(), root.to_owned()))
            {
                return entry.clone();
            }
            cur_scope = self
                .symbol_by_id
                .get(scope_id)
                .and_then(|sym| sym.parent_symbol_id.as_deref());
        }
        None
    }

    fn resolve_on_receiver_type(
        &self,
        rt: &ReceiverType,
        tail: &[&str],
    ) -> (Option<String>, &'static str) {
        if tail.is_empty() {
            return (None, "dynamic");
        }
        let mut cur_rt = rt.clone();
        for (idx, &attr) in tail.iter().enumerate() {
            if !cur_rt.is_internal {
                return (
                    Some(format!("{}.{}", cur_rt.symbol_id, tail[idx..].join("."))),
                    "external",
                );
            }
            if let Some(member) = self.resolve_class_member(&cur_rt.symbol_id, attr) {
                if idx + 1 == tail.len() {
                    return (Some(member.to_owned()), "resolved");
                }
                if let Some(member_sym) = self.symbol_by_id.get(member)
                    && member_sym.kind == "class"
                {
                    cur_rt = ReceiverType {
                        symbol_id: member.to_owned(),
                        is_internal: true,
                    };
                    continue;
                }
                return (None, "unresolved");
            }
            if idx + 1 < tail.len()
                && let Some(attr_rt) = self.resolve_class_attr_type(&cur_rt.symbol_id, attr)
            {
                cur_rt = attr_rt;
                continue;
            }
            return (None, if idx == 0 { "dynamic" } else { "unresolved" });
        }
        (None, "dynamic")
    }

    fn resolve_dotted(
        &self,
        module_id: &str,
        scope_symbol_id: &str,
        dotted_expr: Option<&str>,
        is_local_root: bool,
    ) -> (Option<String>, &'static str) {
        self.resolve_dotted_with_receiver(
            module_id,
            scope_symbol_id,
            dotted_expr,
            is_local_root,
            false,
        )
    }

    fn resolve_dotted_with_receiver(
        &self,
        module_id: &str,
        scope_symbol_id: &str,
        dotted_expr: Option<&str>,
        is_local_root: bool,
        allow_receiver: bool,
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
            if allow_receiver
                && root == "self"
                && parts.len() >= 3
                && let Some(attr_rt) = self.resolve_class_attr_type(parent_id, parts[1])
            {
                return self.resolve_on_receiver_type(&attr_rt, &parts[2..]);
            }
            return (None, "dynamic");
        }

        if is_local_root {
            if allow_receiver
                && parts.len() >= 2
                && let Some(rt) = self.resolve_receiver_var(module_id, scope_symbol_id, root)
            {
                return self.resolve_on_receiver_type(&rt, &parts[1..]);
            }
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
                    if let Some(cur_sym) = self.symbol_by_id.get(cur_id.as_str()) {
                        if cur_sym.kind == "class"
                            && let Some(nxt) = self.resolve_class_member(&cur_id, attr)
                        {
                            nxt.clone_into(&mut cur_id);
                            continue;
                        }
                        if allow_receiver
                            && cur_sym.kind == "class"
                            && idx + 1 < parts.len()
                            && let Some(attr_rt) = self.resolve_class_attr_type(&cur_id, attr)
                        {
                            return self.resolve_on_receiver_type(&attr_rt, &parts[idx + 1..]);
                        }
                        if allow_receiver
                            && cur_sym.kind == "variable"
                            && let Some(var_rt) = self.symbol_var_types.get(cur_id.as_str())
                        {
                            return self.resolve_on_receiver_type(var_rt, &parts[idx..]);
                        }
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
        scope_var_types: HashMap::new(),
        symbol_var_types: HashMap::new(),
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

    // Pass 2b: resolve decorators and parameters first so optional receiver typing can use them.
    let mut resolved_decorators = Vec::new();
    let mut resolved_parameters = Vec::new();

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
    }

    // Pass 2c: collect unambiguous parameter annotations, annotated variables, and constructor bindings.
    let mut var_accs: HashMap<(String, String), VarBindingAcc> = HashMap::new();
    for param in &resolved_parameters {
        let is_method_self_or_cls = index
            .symbol_by_id
            .get(param.symbol_id.as_str())
            .is_some_and(|s| s.kind == "method")
            && matches!(param.name.as_str(), "self" | "cls");
        if is_method_self_or_cls {
            continue;
        }
        let acc = var_accs
            .entry((param.symbol_id.clone(), param.name.clone()))
            .or_default();
        if let Some(ann_id) = param.annotation_symbol_id.as_deref() {
            let status = if index.internal_module_ids.contains(ann_id)
                || index.symbol_by_id.contains_key(ann_id)
            {
                "resolved"
            } else {
                "external"
            };
            if let Some(rt) = index.classify_annotation_target(ann_id, status) {
                acc.param_types.insert(rt);
            } else {
                acc.has_param_unknown = true;
            }
        } else {
            acc.has_param_unknown = true;
        }
    }

    for mod_facts in raw_modules {
        for vb in &mod_facts.var_bindings {
            let acc = var_accs
                .entry((vb.scope_symbol_id.clone(), vb.name.clone()))
                .or_default();
            match vb.kind {
                VarBindingKind::Annotation => {
                    if let Some(expr) = vb.expr.as_deref()
                        && let (Some(tgt), st) = index.resolve_dotted(
                            &mod_facts.module_id,
                            &vb.scope_symbol_id,
                            Some(expr),
                            false,
                        )
                        && let Some(rt) = index.classify_annotation_target(&tgt, st)
                    {
                        acc.ann_types.insert(rt);
                    } else {
                        acc.has_ann_unknown = true;
                    }
                }
                VarBindingKind::Constructor => {
                    if let Some(expr) = vb.expr.as_deref()
                        && let (Some(tgt), st) = index.resolve_dotted(
                            &mod_facts.module_id,
                            &vb.scope_symbol_id,
                            Some(expr),
                            false,
                        )
                        && let Some(rt) = index.classify_constructor_target(&tgt, st)
                    {
                        acc.ctor_types.insert(rt);
                    } else {
                        acc.has_unknown_assign = true;
                    }
                }
                VarBindingKind::WithConstructor => {
                    if let Some(expr) = vb.expr.as_deref()
                        && let (Some(tgt), st) = index.resolve_dotted(
                            &mod_facts.module_id,
                            &vb.scope_symbol_id,
                            Some(expr),
                            false,
                        )
                        && let Some(rt) = index.resolve_with_context_target(&tgt, st)
                    {
                        acc.ctor_types.insert(rt);
                    } else {
                        acc.has_unknown_assign = true;
                    }
                }
                VarBindingKind::Unknown => {
                    acc.has_unknown_assign = true;
                }
            }
        }
    }

    let mut scope_var_types: HashMap<(String, String), Option<ReceiverType>> = HashMap::new();
    let mut symbol_var_types: HashMap<String, ReceiverType> = HashMap::new();
    for ((scope_id, var_name), acc) in var_accs {
        let finalized = acc.finalize();
        if index.internal_module_ids.contains(scope_id.as_str()) {
            if let Some(rt) = finalized
                && let Some(defs) = index.module_defs.get(scope_id.as_str())
                && let Some(&sym_id) = defs.get(var_name.as_str())
            {
                symbol_var_types.insert(sym_id.to_owned(), rt);
            }
        } else {
            scope_var_types.insert((scope_id, var_name), finalized);
        }
    }
    index.scope_var_types = scope_var_types;
    index.symbol_var_types = symbol_var_types;

    // Pass 2d: resolve refs and call sites using receiver types where available.
    let mut resolved_refs = Vec::new();
    let mut resolved_call_sites = Vec::new();

    for mod_facts in raw_modules {
        for r in &mod_facts.refs {
            let allow_receiver = r.ref_kind != "annotation";
            let (target_id, status) = index.resolve_dotted_with_receiver(
                &mod_facts.module_id,
                &r.from_symbol_id,
                r.target_expr.as_deref(),
                r.is_local_root,
                allow_receiver,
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
            let (target_id, _) = index.resolve_dotted_with_receiver(
                &mod_facts.module_id,
                &cs.from_symbol_id,
                cs.target_expr.as_deref(),
                cs.is_local_root,
                true,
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
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    reason = "unit tests unwrap fixture extraction and query lookups"
)]
mod tests {
    use crate::extractor::extract_file_facts;

    use super::resolve_workspace;

    fn resolve_files(files: &[(&str, &str, bool)]) -> crate::models::ResolvedWorkspace {
        let raw: Vec<_> = files
            .iter()
            .map(|(mod_id, src, is_pkg)| {
                let path = format!("{}.py", mod_id.replace('.', "/"));
                extract_file_facts(&path, src, mod_id, *is_pkg, "h").unwrap()
            })
            .collect();
        resolve_workspace(&raw)
    }

    #[test]
    fn parameter_annotations_resolve_external_and_internal_receivers() {
        let ws = resolve_files(&[
            (
                "app.clients",
                "class BaseClient:\n    def send(self, url: str):\n        return url\n\nclass ApiClient(BaseClient):\n    def get(self, url: str):\n        return self.send(url)\n",
                false,
            ),
            (
                "app.service",
                "from typing import Annotated, Any, Optional\nimport httpx\nfrom httpx import AsyncClient\nfrom app.clients import ApiClient\n\ndef fetch_sync(client: httpx.Client, url: str):\n    return client.get(url)\n\nasync def fetch_async(client: Optional[AsyncClient], url: str):\n    return await client.get(url)\n\ndef fetch_union(client: Annotated[httpx.Client, 'meta'] | None, url: str):\n    return client.post(url)\n\ndef fetch_internal(client: ApiClient, url: str):\n    client.get(url)\n    return client.send(url)\n\ndef fetch_untyped(client, url: str):\n    return client.get(url)\n\ndef fetch_any(client: Any, url: str):\n    return client.get(url)\n",
                false,
            ),
        ]);

        let call_ref = |fn_name: &str, expr: &str| {
            ws.refs
                .iter()
                .find(|r| {
                    r.from_symbol_id == format!("app.service:{fn_name}")
                        && r.ref_kind == "call"
                        && r.raw_expr == expr
                })
                .unwrap()
        };

        let sync_ref = call_ref("fetch_sync", "client.get");
        assert_eq!(sync_ref.to_symbol_id.as_deref(), Some("httpx:Client.get"));
        assert_eq!(sync_ref.resolution_status, "external");

        let async_ref = call_ref("fetch_async", "client.get");
        assert_eq!(
            async_ref.to_symbol_id.as_deref(),
            Some("httpx:AsyncClient.get")
        );
        assert_eq!(async_ref.resolution_status, "external");

        let union_ref = call_ref("fetch_union", "client.post");
        assert_eq!(union_ref.to_symbol_id.as_deref(), Some("httpx:Client.post"));
        assert_eq!(union_ref.resolution_status, "external");

        let internal_get = call_ref("fetch_internal", "client.get");
        assert_eq!(
            internal_get.to_symbol_id.as_deref(),
            Some("app.clients:ApiClient.get")
        );
        assert_eq!(internal_get.resolution_status, "resolved");

        let internal_send = call_ref("fetch_internal", "client.send");
        assert_eq!(
            internal_send.to_symbol_id.as_deref(),
            Some("app.clients:BaseClient.send")
        );
        assert_eq!(internal_send.resolution_status, "resolved");

        let untyped = call_ref("fetch_untyped", "client.get");
        assert_eq!(untyped.to_symbol_id, None);
        assert_eq!(untyped.resolution_status, "dynamic");

        let any_typed = call_ref("fetch_any", "client.get");
        assert_eq!(any_typed.to_symbol_id, None);
        assert_eq!(any_typed.resolution_status, "dynamic");
    }

    #[test]
    fn constructor_and_annotated_bindings_respect_ambiguity_and_shadowing() {
        let ws = resolve_files(&[(
            "app.ops",
            "import httpx\nimport requests\n\nclass Cursor:\n    def execute(self, sql: str):\n        return sql\n\nclass Pool:\n    def __enter__(self) -> Cursor:\n        return Cursor()\n\nclass UnannotatedPool:\n    def __enter__(self):\n        return Cursor()\n\ndef local_ctor(url: str):\n    client = httpx.Client()\n    return client.get(url)\n\ndef with_ctor(url: str):\n    with httpx.Client() as client:\n        return client.get(url)\n\ndef with_internal_typed_enter(sql: str):\n    with Pool() as cur:\n        return cur.execute(sql)\n\ndef with_internal_untyped_enter(sql: str):\n    with UnannotatedPool() as cur:\n        return cur.execute(sql)\n\ndef ann_assign(url: str):\n    client: httpx.Client = build_client()\n    return client.get(url)\n\ndef lowercase_call(url: str):\n    resp = httpx.get(url)\n    return resp.json()\n\ndef conflicting_ctors(flag: bool, url: str):\n    if flag:\n        client = httpx.Client()\n    else:\n        client = requests.Session()\n    return client.get(url)\n\ndef reassigned_unknown(url: str):\n    client = httpx.Client()\n    client = make_other()\n    return client.get(url)\n\ndef optional_param_fallback(url: str, client: httpx.Client | None = None):\n    if client is None:\n        client = httpx.Client()\n    return client.get(url)\n\ndef outer(client: httpx.Client):\n    def captured(url: str):\n        return client.get(url)\n    def shadowed(client, url: str):\n        return client.get(url)\n    return captured, shadowed\n",
            false,
        )]);

        let call_ref = |scope: &str, expr: &str| {
            ws.refs
                .iter()
                .find(|r| {
                    r.from_symbol_id == format!("app.ops:{scope}")
                        && r.ref_kind == "call"
                        && r.raw_expr == expr
                })
                .unwrap()
        };

        assert_eq!(
            call_ref("local_ctor", "client.get").to_symbol_id.as_deref(),
            Some("httpx:Client.get")
        );
        assert_eq!(
            call_ref("with_ctor", "client.get").to_symbol_id.as_deref(),
            Some("httpx:Client.get")
        );
        assert_eq!(
            call_ref("with_internal_typed_enter", "cur.execute")
                .to_symbol_id
                .as_deref(),
            Some("app.ops:Cursor.execute")
        );
        assert_eq!(
            call_ref("with_internal_untyped_enter", "cur.execute").resolution_status,
            "dynamic"
        );
        assert_eq!(
            call_ref("ann_assign", "client.get").to_symbol_id.as_deref(),
            Some("httpx:Client.get")
        );
        assert_eq!(
            call_ref("lowercase_call", "resp.json").resolution_status,
            "dynamic"
        );
        assert_eq!(
            call_ref("conflicting_ctors", "client.get").resolution_status,
            "dynamic"
        );
        assert_eq!(
            call_ref("reassigned_unknown", "client.get").resolution_status,
            "dynamic"
        );
        assert_eq!(
            call_ref("optional_param_fallback", "client.get")
                .to_symbol_id
                .as_deref(),
            Some("httpx:Client.get")
        );
        assert_eq!(
            call_ref("outer.captured", "client.get")
                .to_symbol_id
                .as_deref(),
            Some("httpx:Client.get")
        );
        assert_eq!(
            call_ref("outer.shadowed", "client.get").resolution_status,
            "dynamic"
        );
    }

    #[test]
    fn module_level_and_class_attr_bindings_resolve_across_modules() {
        let ws = resolve_files(&[
            (
                "app.http",
                "import httpx\nshared_client = httpx.Client()\n",
                false,
            ),
            (
                "app.use",
                "import httpx\nfrom app.http import shared_client\n\nclass Gateway:\n    client: httpx.Client\n    def __init__(self):\n        self.session = httpx.AsyncClient()\n    def fetch(self, url: str):\n        self.client.get(url)\n        self.session.get(url)\n        return shared_client.post(url)\n",
                false,
            ),
        ]);

        let calls: Vec<(&str, Option<&str>)> = ws
            .refs
            .iter()
            .filter(|r| r.from_symbol_id == "app.use:Gateway.fetch" && r.ref_kind == "call")
            .map(|r| (r.raw_expr.as_str(), r.to_symbol_id.as_deref()))
            .collect();

        assert!(calls.contains(&("self.client.get", Some("httpx:Client.get"))));
        assert!(calls.contains(&("self.session.get", Some("httpx:AsyncClient.get"))));
        assert!(calls.contains(&("shared_client.post", Some("httpx:Client.post"))));
    }
}
