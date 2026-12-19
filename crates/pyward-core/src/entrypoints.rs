use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::fs;
use std::path::Path;

use serde_json::Value;

use crate::discovery::{CustomEntrypointPack, load_custom_entrypoint_packs};
use crate::error::PywardError;
use crate::globmatch::{decorator_matches, fnmatch_case, match_any, match_module, match_symbol};
use crate::models::{EntrypointMap, RawSymbol, ResolvedDecorator, ResolvedWorkspace};
use crate::store::FactStore;

/// Built-in framework & project entry-point pack names.
pub const BUILTIN_PACKS: [&str; 7] = [
    "fastapi",
    "pytest",
    "pydantic",
    "cli-main",
    "pyproject-scripts",
    "django",
    "unittest",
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
    matches!(attr, "command" | "callback" | "group" | "result_callback")
}

fn is_cli_command_base(base_expr: &str, base_sym: Option<&str>) -> bool {
    let matches_cli_sym = base_sym.is_some_and(|s| {
        (s.starts_with("cleo.")
            || s.starts_with("cleo:")
            || s.starts_with("click.")
            || s.starts_with("click:")
            || s.starts_with("typer.")
            || s.starts_with("typer:"))
            && matches!(
                s.rsplit([':', '.']).next(),
                Some(
                    "Command"
                        | "Group"
                        | "BaseCommand"
                        | "MultiCommand"
                        | "TyperCommand"
                        | "TyperGroup"
                )
            )
    });
    let matches_cli_expr = matches!(
        base_expr,
        "click.Command"
            | "click.Group"
            | "click.BaseCommand"
            | "click.MultiCommand"
            | "cleo.commands.Command"
            | "cleo.commands.command.Command"
            | "cleo.Command"
            | "typer.core.TyperCommand"
            | "typer.core.TyperGroup"
    );
    matches_cli_sym || matches_cli_expr
}

fn is_cli_command_method(name: &str) -> bool {
    matches!(
        name,
        "handle"
            | "configure"
            | "execute"
            | "initialize"
            | "interact"
            | "invoke"
            | "main"
            | "get_command"
            | "list_commands"
            | "format_help"
            | "parse_args"
            | "make_context"
            | "get_params"
    )
}

fn is_django_model_base(base_expr: &str, base_sym: Option<&str>) -> bool {
    matches!(
        base_expr,
        "Model" | "models.Model" | "AbstractUser" | "AbstractBaseUser" | "PermissionsMixin"
    ) || base_expr.ends_with(".models.Model")
        || base_expr.ends_with(".Model")
        || base_sym.is_some_and(|s| {
            s.starts_with("django.")
                && matches!(
                    s.rsplit([':', '.']).next(),
                    Some("Model" | "AbstractUser" | "AbstractBaseUser" | "PermissionsMixin")
                )
        })
}

fn is_django_model_hook(name: &str) -> bool {
    matches!(
        name,
        "clean"
            | "clean_fields"
            | "full_clean"
            | "validate_unique"
            | "validate_constraints"
            | "save"
            | "save_base"
            | "delete"
            | "get_absolute_url"
            | "natural_key"
            | "prepare_database_save"
            | "refresh_from_db"
            | "get_deferred_fields"
            | "serializable_value"
            | "unique_error_message"
    )
}

fn is_django_admin_base(base_expr: &str, base_sym: Option<&str>) -> bool {
    matches!(
        base_expr,
        "ModelAdmin" | "TabularInline" | "StackedInline" | "InlineModelAdmin"
    ) || base_expr.ends_with(".ModelAdmin")
        || base_expr.ends_with(".TabularInline")
        || base_expr.ends_with(".StackedInline")
        || base_expr.ends_with(".InlineModelAdmin")
        || base_sym.is_some_and(|s| {
            s.starts_with("django.contrib.admin")
                && matches!(
                    s.rsplit([':', '.']).next(),
                    Some("ModelAdmin" | "TabularInline" | "StackedInline" | "InlineModelAdmin")
                )
        })
}

fn is_django_admin_method(name: &str) -> bool {
    matches!(
        name,
        "get_queryset"
            | "get_object"
            | "get_form"
            | "get_formset"
            | "get_formsets_with_inlines"
            | "get_fields"
            | "get_fieldsets"
            | "get_list_display"
            | "get_list_display_links"
            | "get_list_filter"
            | "get_list_select_related"
            | "get_search_fields"
            | "get_search_results"
            | "get_ordering"
            | "get_readonly_fields"
            | "get_prepopulated_fields"
            | "get_exclude"
            | "get_inline_instances"
            | "get_inlines"
            | "get_actions"
            | "get_urls"
            | "save_model"
            | "delete_model"
            | "delete_queryset"
            | "save_formset"
            | "save_related"
            | "has_add_permission"
            | "has_change_permission"
            | "has_delete_permission"
            | "has_view_permission"
            | "has_module_permission"
            | "formfield_for_foreignkey"
            | "formfield_for_manytomany"
            | "formfield_for_choice_field"
            | "formfield_for_dbfield"
            | "response_add"
            | "response_change"
            | "response_delete"
            | "changelist_view"
            | "change_view"
            | "add_view"
            | "delete_view"
            | "history_view"
            | "lookup_allowed"
            | "to_field_allowed"
            | "render_change_form"
            | "get_changelist"
            | "get_changelist_form"
            | "get_changelist_formset"
            | "get_deleted_objects"
            | "log_addition"
            | "log_change"
            | "log_deletion"
            | "message_user"
    )
}

fn is_django_migration_base(base_expr: &str, base_sym: Option<&str>) -> bool {
    base_expr == "Migration"
        || base_expr == "migrations.Migration"
        || base_expr.ends_with(".Migration")
        || base_sym.is_some_and(|s| {
            s.starts_with("django.db.migrations")
                && s.rsplit([':', '.']).next() == Some("Migration")
        })
}

fn is_django_command_base(base_expr: &str, base_sym: Option<&str>) -> bool {
    matches!(base_expr, "BaseCommand" | "AppCommand" | "LabelCommand")
        || base_expr.ends_with(".BaseCommand")
        || base_expr.ends_with(".AppCommand")
        || base_expr.ends_with(".LabelCommand")
        || base_sym.is_some_and(|s| {
            s.starts_with("django.core.management")
                && matches!(
                    s.rsplit([':', '.']).next(),
                    Some("BaseCommand" | "AppCommand" | "LabelCommand")
                )
        })
}

fn is_django_command_method(name: &str) -> bool {
    matches!(
        name,
        "handle"
            | "add_arguments"
            | "handle_app_config"
            | "handle_label"
            | "create_parser"
            | "print_help"
            | "execute"
            | "check"
            | "check_migrations"
            | "get_version"
    )
}

fn is_django_cbv_base(base_expr: &str, base_sym: Option<&str>) -> bool {
    let tail = base_expr.rsplit('.').next().unwrap_or("");
    matches!(
        tail,
        "TemplateView"
            | "RedirectView"
            | "ListView"
            | "DetailView"
            | "FormView"
            | "CreateView"
            | "UpdateView"
            | "DeleteView"
            | "ArchiveIndexView"
            | "YearArchiveView"
            | "MonthArchiveView"
            | "WeekArchiveView"
            | "DayArchiveView"
            | "TodayArchiveView"
            | "DateDetailView"
            | "APIView"
            | "GenericAPIView"
            | "ViewSet"
            | "ModelViewSet"
            | "ReadOnlyModelViewSet"
            | "GenericViewSet"
    ) || base_sym.is_some_and(|s| {
        (s.starts_with("django.views") || s.starts_with("rest_framework"))
            && s.rsplit([':', '.'])
                .next()
                .is_some_and(|t| t.ends_with("View") || t.ends_with("ViewSet"))
    })
}

fn is_django_cbv_method(name: &str) -> bool {
    matches!(
        name,
        "get"
            | "post"
            | "put"
            | "patch"
            | "delete"
            | "head"
            | "options"
            | "trace"
            | "dispatch"
            | "setup"
            | "http_method_not_allowed"
            | "get_queryset"
            | "get_object"
            | "get_context_data"
            | "get_context_object_name"
            | "get_template_names"
            | "get_form_class"
            | "get_form"
            | "get_form_kwargs"
            | "get_initial"
            | "get_success_url"
            | "form_valid"
            | "form_invalid"
            | "get_paginate_by"
            | "get_ordering"
            | "get_redirect_url"
    )
}

fn is_django_form_base(base_expr: &str, base_sym: Option<&str>) -> bool {
    matches!(
        base_expr,
        "forms.Form"
            | "forms.ModelForm"
            | "ModelForm"
            | "BaseForm"
            | "BaseModelForm"
            | "BaseFormSet"
            | "BaseModelFormSet"
            | "BaseInlineFormSet"
    ) || base_expr.ends_with(".ModelForm")
        || base_expr.ends_with(".forms.Form")
        || base_sym.is_some_and(|s| {
            s.starts_with("django.forms")
                && matches!(
                    s.rsplit([':', '.']).next(),
                    Some(
                        "Form"
                            | "ModelForm"
                            | "BaseForm"
                            | "BaseModelForm"
                            | "BaseFormSet"
                            | "BaseModelFormSet"
                            | "BaseInlineFormSet"
                    )
                )
        })
}

fn is_django_form_method(name: &str) -> bool {
    name == "clean"
        || name.starts_with("clean_")
        || matches!(name, "save" | "is_valid" | "full_clean" | "add_prefix")
}

fn is_unittest_base(base_expr: &str, base_sym: Option<&str>) -> bool {
    let tail = base_expr.rsplit('.').next().unwrap_or("");
    matches!(
        tail,
        "TestCase"
            | "SimpleTestCase"
            | "TransactionTestCase"
            | "LiveServerTestCase"
            | "StaticLiveServerTestCase"
            | "IsolatedAsyncioTestCase"
            | "AsyncTestCase"
    ) || base_sym.is_some_and(|s| {
        (s.starts_with("unittest") || s.starts_with("django.test") || s.starts_with("asynctest"))
            && s.rsplit([':', '.'])
                .next()
                .is_some_and(|t| t.ends_with("TestCase"))
    })
}

fn is_unittest_method(name: &str) -> bool {
    name.starts_with("test_")
        || name.starts_with("setUp")
        || name.starts_with("tearDown")
        || matches!(
            name,
            "asyncSetUp"
                | "asyncTearDown"
                | "shortDescription"
                | "id"
                | "run"
                | "debug"
                | "doCleanups"
        )
}

struct ModuleRef<'a> {
    raw_expr: &'a str,
    to_symbol_id: &'a str,
    line: usize,
    ref_kind: &'a str,
    from_symbol_id: &'a str,
}

struct ModuleImport<'a> {
    to_module_id: &'a str,
    imported_name: Option<&'a str>,
    target_symbol_id: Option<&'a str>,
}

struct EntrypointIndex<'a> {
    workspace: &'a ResolvedWorkspace,
    main_guard_mods: BTreeSet<&'a str>,
    symbols: BTreeMap<&'a str, &'a RawSymbol>,
    children_by_parent: HashMap<&'a str, Vec<&'a str>>,
    decs_by_sym: HashMap<&'a str, Vec<&'a ResolvedDecorator>>,
    bases_by_class: HashMap<&'a str, Vec<(&'a str, Option<&'a str>)>>,
    subclasses_by_base: HashMap<&'a str, Vec<&'a str>>,
    load_refs_by_line: HashMap<usize, Vec<(&'a str, &'a str)>>,
    refs_by_module: HashMap<&'a str, Vec<ModuleRef<'a>>>,
    module_imports: HashMap<(&'a str, &'a str), ModuleImport<'a>>,
    reexports_by_mod: HashMap<(&'a str, &'a str), &'a str>,
}

impl<'a> EntrypointIndex<'a> {
    fn new(workspace: &'a ResolvedWorkspace) -> Self {
        let main_guard_mods = workspace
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

        let mut decs_by_sym: HashMap<&str, Vec<&ResolvedDecorator>> = HashMap::new();
        for dec in &workspace.decorators {
            decs_by_sym
                .entry(dec.target_symbol_id.as_str())
                .or_default()
                .push(dec);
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
        let mut refs_by_module: HashMap<&str, Vec<ModuleRef<'_>>> = HashMap::new();
        for r in &workspace.refs {
            if let Some(ref to_sym) = r.to_symbol_id {
                if r.ref_kind == "load" {
                    load_refs_by_line
                        .entry(r.line)
                        .or_default()
                        .push((r.from_symbol_id.as_str(), to_sym.as_str()));
                }
                refs_by_module
                    .entry(r.from_module_id.as_str())
                    .or_default()
                    .push(ModuleRef {
                        raw_expr: r.raw_expr.as_str(),
                        to_symbol_id: to_sym.as_str(),
                        line: r.line,
                        ref_kind: r.ref_kind.as_str(),
                        from_symbol_id: r.from_symbol_id.as_str(),
                    });
            }
        }

        let mut module_imports = HashMap::new();
        for imp in &workspace.imports {
            if imp.in_symbol_id.is_none() && imp.alias != "*" {
                module_imports.insert(
                    (imp.from_module_id.as_str(), imp.alias.as_str()),
                    ModuleImport {
                        to_module_id: imp.to_module_id.as_str(),
                        imported_name: imp.imported_name.as_deref(),
                        target_symbol_id: imp.target_symbol_id.as_deref(),
                    },
                );
            }
        }

        let mut reexports_by_mod = HashMap::new();
        for rx in &workspace.reexports {
            reexports_by_mod.insert(
                (rx.exporting_module_id.as_str(), rx.exported_name.as_str()),
                rx.target_symbol_id.as_str(),
            );
        }

        Self {
            workspace,
            main_guard_mods,
            symbols,
            children_by_parent,
            decs_by_sym,
            bases_by_class,
            subclasses_by_base,
            load_refs_by_line,
            refs_by_module,
            module_imports,
            reexports_by_mod,
        }
    }

    fn add_ep(
        &self,
        rows: &mut EntrypointMap,
        symbol_id: Option<&str>,
        pack: &str,
        reason: String,
    ) {
        if let Some(sid) = symbol_id
            && self.symbols.contains_key(sid)
        {
            rows.entry((sid.to_owned(), pack.to_owned()))
                .or_insert(reason);
        }
    }

    /// Return `(direct_classes, transitive_classes)` seeded by `is_direct_base` and `extra_seeds`.
    fn collect_subclasses<F>(
        &self,
        is_direct_base: F,
        extra_seeds: &[&'a str],
    ) -> (BTreeSet<&'a str>, BTreeSet<&'a str>)
    where
        F: Fn(&str, Option<&str>) -> bool,
    {
        let mut direct: BTreeSet<&'a str> = BTreeSet::new();
        let mut seen: BTreeSet<&'a str> = BTreeSet::new();
        let mut queue: VecDeque<&'a str> = VecDeque::new();

        for (&cls_id, bases) in &self.bases_by_class {
            if bases
                .iter()
                .any(|&(b_expr, b_sym)| is_direct_base(b_expr, b_sym))
            {
                direct.insert(cls_id);
                if seen.insert(cls_id) {
                    queue.push_back(cls_id);
                }
            }
        }
        for &seed in extra_seeds {
            direct.insert(seed);
            if seen.insert(seed) {
                queue.push_back(seed);
            }
        }

        let mut transitive: BTreeSet<&'a str> = BTreeSet::new();
        while let Some(cur) = queue.pop_front() {
            if let Some(subs) = self.subclasses_by_base.get(cur) {
                for &sub in subs {
                    if seen.insert(sub) {
                        transitive.insert(sub);
                        queue.push_back(sub);
                    }
                }
            }
        }

        (direct, transitive)
    }

    fn mark_class_children<F>(
        &self,
        rows: &mut EntrypointMap,
        cls_id: &str,
        pack: &str,
        reason: &str,
        include_meta: bool,
        is_hook_method: F,
    ) where
        F: Fn(&str) -> bool,
    {
        let Some(children) = self.children_by_parent.get(cls_id) else {
            return;
        };
        for &child_id in children {
            let Some(child) = self.symbols.get(child_id) else {
                continue;
            };
            if (child.kind == "class"
                && include_meta
                && matches!(child.name.as_str(), "Meta" | "Media"))
                || (child.kind == "method" && is_hook_method(child.name.as_str()))
            {
                self.add_ep(rows, Some(child_id), pack, reason.to_owned());
            }
        }
    }

    fn resolve_expr_in_module(
        &self,
        from_module_id: &str,
        expr: &str,
        prefer_line: usize,
    ) -> Option<String> {
        let trimmed = expr.trim();
        if trimmed.is_empty() {
            return None;
        }

        // 1. Check already-resolved `refs` in the module (preferring closest line >= call line).
        if let Some(mod_refs) = self.refs_by_module.get(from_module_id) {
            let mut best: Option<(usize, &str)> = None;
            for mr in mod_refs {
                if mr.raw_expr == trimmed && self.symbols.contains_key(mr.to_symbol_id) {
                    let dist = mr.line.abs_diff(prefer_line);
                    if best.is_none_or(|(b_dist, _)| dist < b_dist) {
                        best = Some((dist, mr.to_symbol_id));
                    }
                }
            }
            if let Some((_, sid)) = best {
                return Some(sid.to_owned());
            }
        }

        // 2. Same-module symbol (`module:expr` or `module:Outer.Inner`).
        let local_cand = format!("{from_module_id}:{trimmed}");
        if self.symbols.contains_key(local_cand.as_str()) {
            return Some(local_cand);
        }

        // 3. Module-level import + reexport / submodule lookup (for e.g. `views.BookView.as_view()`).
        let parts: Vec<&str> = trimmed.split('.').collect();
        let imp = self.module_imports.get(&(from_module_id, parts[0]))?;

        if parts.len() == 1 {
            return imp
                .target_symbol_id
                .filter(|t| self.symbols.contains_key(t))
                .map(ToOwned::to_owned);
        }

        // Bare `import pkg.submod`: try `parts[..k]:parts[k..]` directly.
        if imp.imported_name.is_none()
            && parts[0] == imp.to_module_id.split('.').next().unwrap_or("")
            && imp.to_module_id.contains('.')
        {
            for k in 1..parts.len() {
                let cand = format!("{}:{}", parts[..k].join("."), parts[k..].join("."));
                if self.symbols.contains_key(cand.as_str()) {
                    return Some(cand);
                }
            }
        }

        let base = imp.target_symbol_id?;
        if base.contains(':') {
            let cand = format!("{base}.{}", parts[1..].join("."));
            if self.symbols.contains_key(cand.as_str()) {
                return Some(cand);
            }
            return None;
        }

        // `base` is an internal module ID (e.g., `from . import views`).
        let direct_cand = format!("{base}:{}", parts[1..].join("."));
        if self.symbols.contains_key(direct_cand.as_str()) {
            return Some(direct_cand);
        }
        if parts.len() == 2
            && let Some(&rx_target) = self.reexports_by_mod.get(&(base, parts[1]))
            && self.symbols.contains_key(rx_target)
        {
            return Some(rx_target.to_owned());
        }
        for k in 2..parts.len() {
            let sub_mod = format!("{base}.{}", parts[1..k].join("."));
            let sub_cand = format!("{sub_mod}:{}", parts[k..].join("."));
            if self.symbols.contains_key(sub_cand.as_str()) {
                return Some(sub_cand);
            }
            if k + 1 == parts.len()
                && let Some(&rx_target) = self.reexports_by_mod.get(&(sub_mod.as_str(), parts[k]))
                && self.symbols.contains_key(rx_target)
            {
                return Some(rx_target.to_owned());
            }
        }

        None
    }

    fn detect_fastapi(&self, rows: &mut EntrypointMap) {
        let mut fastapi_roots: BTreeSet<&str> = BTreeSet::new();
        for &sid in self.symbols.keys() {
            if let Some(decs) = self.decs_by_sym.get(sid) {
                for dec in decs {
                    if let Some(attr) = dec.attr_name.as_deref()
                        && (matches!(dec.root_name.as_str(), "router" | "app")
                            || dec.root_name.ends_with("_router"))
                        && is_fastapi_decorator_attr(attr)
                    {
                        self.add_ep(
                            rows,
                            Some(sid),
                            "fastapi",
                            format!("FastAPI decorator @{}.{attr}", dec.root_name),
                        );
                        fastapi_roots.insert(sid);
                    }
                }
            }
        }

        // FastAPI(lifespan=...)
        for cs in &self.workspace.call_sites {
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
                        self.load_refs_by_line.get(&cs.line).and_then(|list| {
                            list.iter()
                                .find(|(_, t_id)| t_id.ends_with(&suffix))
                                .map(|(_, t_id)| (*t_id).to_owned())
                        });
                    if matched_sym.is_none() {
                        let cand = format!("{}:{target_name}", cs.from_module_id);
                        if self.symbols.contains_key(cand.as_str()) {
                            matched_sym = Some(cand);
                        }
                    }
                    self.add_ep(
                        rows,
                        matched_sym.as_deref(),
                        "fastapi",
                        "FastAPI lifespan handler".to_owned(),
                    );
                }
            }
        }

        // Depends(fn) callbacks referenced from FastAPI routes or parameter defaults
        for param in &self.workspace.parameters {
            let sym_id = param.symbol_id.as_str();
            if fastapi_roots.contains(sym_id)
                && param
                    .default_expr
                    .as_deref()
                    .is_some_and(|e| e.contains("Depends"))
            {
                if let Some(ref dc) = param.default_call_symbol_id {
                    self.add_ep(
                        rows,
                        Some(dc.as_str()),
                        "fastapi",
                        "FastAPI Depends() provider".to_owned(),
                    );
                }
                if let Some(line_refs) = self.load_refs_by_line.get(&param.line) {
                    for &(fs, t_id) in line_refs {
                        if fs == sym_id && param.default_call_symbol_id.as_deref() != Some(t_id) {
                            self.add_ep(
                                rows,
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

    fn detect_pytest(&self, rows: &mut EntrypointMap) {
        for (&sid, sym) in &self.symbols {
            if matches!(sym.kind.as_str(), "function" | "async_function")
                && sym.name.starts_with("test_")
            {
                self.add_ep(rows, Some(sid), "pytest", "pytest test function".to_owned());
            } else if sym.kind == "class" && sym.name.starts_with("Test") {
                self.add_ep(rows, Some(sid), "pytest", "pytest test class".to_owned());
                self.mark_class_children(
                    rows,
                    sid,
                    "pytest",
                    "pytest test class method",
                    false,
                    |n| {
                        n.starts_with("test_")
                            || n.starts_with("setup_")
                            || n.starts_with("teardown_")
                    },
                );
            } else if (sym.module_id == "conftest" || sym.module_id.ends_with(".conftest"))
                && sym.name.starts_with("pytest_")
            {
                self.add_ep(rows, Some(sid), "pytest", "pytest conftest hook".to_owned());
            } else if self.decs_by_sym.get(sid).is_some_and(|decs| {
                decs.iter().any(|dec| {
                    dec.root_name == "fixture"
                        || dec.attr_name.as_deref() == Some("fixture")
                        || dec.root_name == "mark"
                })
            }) {
                self.add_ep(
                    rows,
                    Some(sid),
                    "pytest",
                    "pytest fixture or marker".to_owned(),
                );
            }
        }
    }

    fn detect_pydantic(&self, rows: &mut EntrypointMap) {
        let (direct, transitive) = self.collect_subclasses(
            |b_expr, b_sym| {
                b_expr.ends_with("BaseModel") || b_sym.is_some_and(|s| s.ends_with(":BaseModel"))
            },
            &[],
        );
        for cls_id in direct {
            self.add_ep(
                rows,
                Some(cls_id),
                "pydantic",
                "Pydantic BaseModel subclass".to_owned(),
            );
        }
        for cls_id in transitive {
            self.add_ep(
                rows,
                Some(cls_id),
                "pydantic",
                "Transitive Pydantic BaseModel subclass".to_owned(),
            );
        }

        for &sid in self.symbols.keys() {
            if let Some(decs) = self.decs_by_sym.get(sid) {
                for dec in decs {
                    if is_pydantic_validator_name(&dec.root_name)
                        || dec
                            .attr_name
                            .as_deref()
                            .is_some_and(is_pydantic_validator_name)
                    {
                        let label = dec.attr_name.as_deref().unwrap_or(&dec.root_name);
                        self.add_ep(rows, Some(sid), "pydantic", format!("Pydantic @{label}"));
                    }
                }
            }
        }
    }

    fn detect_cli_main(&self, rows: &mut EntrypointMap) {
        for &mod_id in &self.main_guard_mods {
            self.add_ep(
                rows,
                Some(mod_id),
                "cli-main",
                "if __name__ == '__main__' guard".to_owned(),
            );
        }

        for &sid in self.symbols.keys() {
            if let Some(decs) = self.decs_by_sym.get(sid) {
                for dec in decs {
                    let is_cli_sym = dec.resolved_symbol_id.as_deref().is_some_and(|s| {
                        (s.starts_with("click.")
                            || s.starts_with("click:")
                            || s.starts_with("typer.")
                            || s.starts_with("typer:"))
                            && s.rsplit([':', '.'])
                                .next()
                                .is_some_and(is_cli_decorator_attr)
                    });
                    if is_cli_sym
                        || dec.attr_name.as_deref().is_some_and(is_cli_decorator_attr)
                        || matches!(dec.root_name.as_str(), "command" | "group")
                    {
                        let suffix = dec
                            .attr_name
                            .as_deref()
                            .map_or_else(String::new, |a| format!(".{a}"));
                        self.add_ep(
                            rows,
                            Some(sid),
                            "cli-main",
                            format!("CLI @{}{suffix}", dec.root_name),
                        );
                    }
                }
            }
        }

        // Click / Typer / Cleo `Command` subclasses (direct & transitive)
        let (direct, transitive) = self.collect_subclasses(is_cli_command_base, &[]);
        for cls_id in direct.into_iter().chain(transitive) {
            self.add_ep(
                rows,
                Some(cls_id),
                "cli-main",
                "CLI Command subclass".to_owned(),
            );
            self.mark_class_children(
                rows,
                cls_id,
                "cli-main",
                "CLI Command lifecycle method",
                false,
                is_cli_command_method,
            );
        }
    }

    fn detect_pyproject_scripts(&self, root: &Path, rows: &mut EntrypointMap) {
        let pyproject_path = root.join("pyproject.toml");
        let Ok(text) = fs::read_to_string(&pyproject_path) else {
            return;
        };
        let Ok(doc) = text.parse::<toml::Table>() else {
            return;
        };
        let Some(toml::Value::Table(project)) = doc.get("project") else {
            return;
        };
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
                self.add_ep(
                    rows,
                    Some(&cand_id),
                    "pyproject-scripts",
                    format!("pyproject.toml {section_label} '{ep_name}'"),
                );
            }
        }
    }

    fn detect_django(&self, rows: &mut EntrypointMap) {
        // 1. Django models.Model subclasses (+ Meta and lifecycle hooks)
        let (model_direct, model_trans) = self.collect_subclasses(is_django_model_base, &[]);
        for cls_id in model_direct.into_iter().chain(model_trans) {
            self.add_ep(
                rows,
                Some(cls_id),
                "django",
                "Django Model subclass".to_owned(),
            );
            self.mark_class_children(
                rows,
                cls_id,
                "django",
                "Django Model hook",
                true,
                is_django_model_hook,
            );
        }

        // 2. Django admin classes (`ModelAdmin`, `@admin.register`, `admin.site.register`)
        let mut admin_seeds: Vec<&str> = Vec::new();
        for (&sid, sym) in &self.symbols {
            if let Some(decs) = self.decs_by_sym.get(sid) {
                for dec in decs {
                    let is_admin_reg = (dec.root_name == "admin"
                        && dec.attr_name.as_deref() == Some("register"))
                        || dec.resolved_symbol_id.as_deref().is_some_and(|s| {
                            s.starts_with("django.contrib.admin") && s.ends_with(":register")
                        });
                    if is_admin_reg && sym.kind == "class" {
                        admin_seeds.push(sid);
                    }
                    let is_admin_dec = (dec.root_name == "admin"
                        && matches!(dec.attr_name.as_deref(), Some("display" | "action")))
                        || dec.resolved_symbol_id.as_deref().is_some_and(|s| {
                            s.starts_with("django.contrib.admin")
                                && matches!(s.rsplit([':', '.']).next(), Some("display" | "action"))
                        });
                    if is_admin_dec {
                        self.add_ep(
                            rows,
                            Some(sid),
                            "django",
                            "Django @admin.display / @admin.action".to_owned(),
                        );
                    }
                }
            }
        }
        let (admin_direct, admin_trans) =
            self.collect_subclasses(is_django_admin_base, &admin_seeds);
        for cls_id in admin_direct.into_iter().chain(admin_trans) {
            self.add_ep(
                rows,
                Some(cls_id),
                "django",
                "Django ModelAdmin subclass".to_owned(),
            );
            self.mark_class_children(
                rows,
                cls_id,
                "django",
                "Django ModelAdmin hook",
                true,
                is_django_admin_method,
            );
        }

        // 3. Django migrations (`migrations.Migration`)
        let (mig_direct, mig_trans) = self.collect_subclasses(is_django_migration_base, &[]);
        for cls_id in mig_direct.into_iter().chain(mig_trans) {
            self.add_ep(
                rows,
                Some(cls_id),
                "django",
                "Django Migration subclass".to_owned(),
            );
        }

        // 4. Django management commands (`BaseCommand`)
        let (cmd_direct, cmd_trans) = self.collect_subclasses(is_django_command_base, &[]);
        for cls_id in cmd_direct.into_iter().chain(cmd_trans) {
            self.add_ep(
                rows,
                Some(cls_id),
                "django",
                "Django BaseCommand subclass".to_owned(),
            );
            self.mark_class_children(
                rows,
                cls_id,
                "django",
                "Django BaseCommand hook",
                false,
                is_django_command_method,
            );
        }

        // 5. Django class-based views (`View`, `TemplateView`, `ListView`, etc.)
        let (cbv_direct, cbv_trans) = self.collect_subclasses(is_django_cbv_base, &[]);
        for cls_id in cbv_direct.into_iter().chain(cbv_trans) {
            self.add_ep(
                rows,
                Some(cls_id),
                "django",
                "Django View subclass".to_owned(),
            );
            self.mark_class_children(
                rows,
                cls_id,
                "django",
                "Django View method",
                false,
                is_django_cbv_method,
            );
        }

        // 6. Django forms (`Form`, `ModelForm`) and `AppConfig`
        let (form_direct, form_trans) = self.collect_subclasses(is_django_form_base, &[]);
        for cls_id in form_direct.into_iter().chain(form_trans) {
            self.add_ep(
                rows,
                Some(cls_id),
                "django",
                "Django Form subclass".to_owned(),
            );
            self.mark_class_children(
                rows,
                cls_id,
                "django",
                "Django Form hook",
                true,
                is_django_form_method,
            );
        }

        let (appcfg_direct, appcfg_trans) = self.collect_subclasses(
            |b_expr, b_sym| {
                b_expr == "AppConfig"
                    || b_expr.ends_with(".AppConfig")
                    || b_sym.is_some_and(|s| {
                        s.starts_with("django.apps")
                            && s.rsplit([':', '.']).next() == Some("AppConfig")
                    })
            },
            &[],
        );
        for cls_id in appcfg_direct.into_iter().chain(appcfg_trans) {
            self.add_ep(
                rows,
                Some(cls_id),
                "django",
                "Django AppConfig subclass".to_owned(),
            );
            self.mark_class_children(
                rows,
                cls_id,
                "django",
                "Django AppConfig.ready",
                false,
                |n| n == "ready",
            );
        }

        // 7. Django template tags/filters and signal `@receiver` decorators
        for &sid in self.symbols.keys() {
            if let Some(decs) = self.decs_by_sym.get(sid) {
                for dec in decs {
                    let is_tpl_tag = (dec.root_name == "register"
                        && matches!(
                            dec.attr_name.as_deref(),
                            Some(
                                "simple_tag"
                                    | "inclusion_tag"
                                    | "filter"
                                    | "tag"
                                    | "assignment_tag"
                                    | "simple_block_tag"
                            )
                        ))
                        || dec.resolved_symbol_id.as_deref().is_some_and(|s| {
                            s.starts_with("django.template") && s.contains("Library.")
                        });
                    if is_tpl_tag {
                        let label = dec.attr_name.as_deref().unwrap_or("tag");
                        self.add_ep(
                            rows,
                            Some(sid),
                            "django",
                            format!("Django template @{}.{label}", dec.root_name),
                        );
                    }

                    let is_signal_receiver = dec.root_name == "receiver"
                        || dec.attr_name.as_deref() == Some("receiver")
                        || dec.resolved_symbol_id.as_deref().is_some_and(|s| {
                            s.starts_with("django.dispatch") && s.ends_with(":receiver")
                        });
                    if is_signal_receiver {
                        self.add_ep(
                            rows,
                            Some(sid),
                            "django",
                            "Django signal @receiver".to_owned(),
                        );
                    }
                }
            }
        }

        // 8. Django URL patterns (`path`, `re_path`, `url`), `admin.site.register`, and `register.filter`
        for cs in &self.workspace.call_sites {
            let is_internal_call = cs
                .to_symbol_id
                .as_deref()
                .is_some_and(|t| self.symbols.contains_key(t));
            if is_internal_call {
                continue;
            }

            let is_url_call = if let Some(ref tsym) = cs.to_symbol_id {
                tsym.starts_with("django.")
                    && matches!(
                        tsym.rsplit([':', '.']).next(),
                        Some("path" | "re_path" | "url")
                    )
            } else {
                matches!(
                    cs.raw_expr.rsplit('.').next(),
                    Some("path" | "re_path" | "url")
                ) && cs.arg_count >= 2
            };

            if is_url_call {
                self.detect_django_url_target(cs, rows);
                continue;
            }

            let is_admin_site_register = cs.raw_expr.ends_with("site.register")
                || cs.to_symbol_id.as_deref().is_some_and(|s| {
                    s.starts_with("django.contrib.admin") && s.ends_with("register")
                });
            if is_admin_site_register {
                self.detect_call_arg_symbols(
                    cs,
                    rows,
                    "django",
                    "Django admin.site.register() target",
                    true,
                );
                continue;
            }

            let is_template_reg_call = (cs.raw_expr.starts_with("register.")
                && matches!(
                    cs.raw_expr.rsplit('.').next(),
                    Some("filter" | "tag" | "simple_tag" | "inclusion_tag")
                ))
                || cs
                    .to_symbol_id
                    .as_deref()
                    .is_some_and(|s| s.starts_with("django.template") && s.contains("Library."));
            if is_template_reg_call {
                self.detect_call_arg_symbols(
                    cs,
                    rows,
                    "django",
                    "Django template register call target",
                    false,
                );
            }
        }
    }

    fn detect_django_url_target(
        &self,
        cs: &crate::models::ResolvedCallSite,
        rows: &mut EntrypointMap,
    ) {
        let pos_args: Vec<Value> = serde_json::from_str(&cs.pos_args_json).unwrap_or_default();
        let kwargs: Value = serde_json::from_str(&cs.kwargs_json).unwrap_or(Value::Null);
        let view_arg = kwargs.get("view").or_else(|| pos_args.get(1));
        let Some(arg_obj) = view_arg else {
            return;
        };
        let kind = arg_obj.get("kind").and_then(Value::as_str).unwrap_or("");
        let expr = arg_obj.get("expr").and_then(Value::as_str).unwrap_or("");
        let target_expr = if kind == "call" {
            let head = expr.split('(').next().unwrap_or("").trim();
            if head == "include" || head.ends_with(".include") {
                return;
            }
            head.strip_suffix(".as_view").unwrap_or(head)
        } else {
            expr.trim()
        };
        if let Some(sym_id) = self.resolve_expr_in_module(&cs.from_module_id, target_expr, cs.line)
        {
            self.add_ep(
                rows,
                Some(&sym_id),
                "django",
                format!("Django URL {}() target", cs.raw_expr),
            );
            if let Some(sym) = self.symbols.get(sym_id.as_str())
                && sym.kind == "class"
            {
                self.mark_class_children(
                    rows,
                    sym_id.as_str(),
                    "django",
                    "Django CBV URL handler method",
                    false,
                    is_django_cbv_method,
                );
            }
        }
    }

    fn detect_call_arg_symbols(
        &self,
        cs: &crate::models::ResolvedCallSite,
        rows: &mut EntrypointMap,
        pack: &str,
        reason: &str,
        mark_admin_hooks: bool,
    ) {
        let pos_args: Vec<Value> = serde_json::from_str(&cs.pos_args_json).unwrap_or_default();
        for arg in &pos_args {
            let kind = arg.get("kind").and_then(Value::as_str).unwrap_or("");
            if matches!(kind, "name" | "other")
                && let Some(expr) = arg.get("expr").and_then(Value::as_str)
                && let Some(sym_id) = self.resolve_expr_in_module(&cs.from_module_id, expr, cs.line)
            {
                self.add_ep(rows, Some(&sym_id), pack, reason.to_owned());
                if mark_admin_hooks
                    && let Some(sym) = self.symbols.get(sym_id.as_str())
                    && sym.kind == "class"
                {
                    self.mark_class_children(
                        rows,
                        sym_id.as_str(),
                        pack,
                        "Django registered ModelAdmin hook",
                        true,
                        is_django_admin_method,
                    );
                }
            }
        }
        if let Some(mod_refs) = self.refs_by_module.get(cs.from_module_id.as_str()) {
            for mr in mod_refs {
                if mr.line == cs.line
                    && mr.from_symbol_id == cs.from_symbol_id
                    && matches!(mr.ref_kind, "load" | "attribute")
                    && mr.raw_expr != cs.raw_expr
                {
                    self.add_ep(rows, Some(mr.to_symbol_id), pack, reason.to_owned());
                }
            }
        }
    }

    fn detect_unittest(&self, rows: &mut EntrypointMap) {
        let (direct, transitive) = self.collect_subclasses(is_unittest_base, &[]);
        let mut test_modules: BTreeSet<&str> = BTreeSet::new();

        for cls_id in direct.into_iter().chain(transitive) {
            if let Some(sym) = self.symbols.get(cls_id) {
                test_modules.insert(sym.module_id.as_str());
            }
            self.add_ep(
                rows,
                Some(cls_id),
                "unittest",
                "unittest TestCase subclass".to_owned(),
            );
            self.mark_class_children(
                rows,
                cls_id,
                "unittest",
                "unittest test/lifecycle method",
                false,
                is_unittest_method,
            );
        }

        for (&sid, sym) in &self.symbols {
            if sym.is_top_level
                && matches!(sym.kind.as_str(), "function" | "async_function")
                && matches!(
                    sym.name.as_str(),
                    "setUpModule" | "tearDownModule" | "load_tests"
                )
                && (test_modules.contains(sym.module_id.as_str())
                    || sym
                        .module_id
                        .rsplit('.')
                        .next()
                        .is_some_and(|m| m.starts_with("test_") || m.ends_with("_test")))
            {
                self.add_ep(
                    rows,
                    Some(sid),
                    "unittest",
                    "unittest module lifecycle hook".to_owned(),
                );
            }
        }
    }

    fn detect_custom_pack(
        &self,
        pack_name: &str,
        pack: &CustomEntrypointPack,
        rows: &mut EntrypointMap,
    ) {
        for (&sid, sym) in &self.symbols {
            if !pack.modules.is_empty() && match_any(&sym.module_id, &pack.modules, match_module) {
                self.add_ep(
                    rows,
                    Some(sid),
                    pack_name,
                    format!("Custom pack '{pack_name}' module match"),
                );
            }
            if !pack.symbols.is_empty() && match_any(sid, &pack.symbols, match_symbol) {
                self.add_ep(
                    rows,
                    Some(sid),
                    pack_name,
                    format!("Custom pack '{pack_name}' symbol match"),
                );
            }
            if !pack.decorators.is_empty()
                && let Some(decs) = self.decs_by_sym.get(sid)
            {
                for dec in decs {
                    if decorator_matches(
                        &dec.decorator_expr,
                        &dec.root_name,
                        dec.attr_name.as_deref(),
                        dec.resolved_symbol_id.as_deref(),
                        &pack.decorators,
                    ) {
                        self.add_ep(
                            rows,
                            Some(sid),
                            pack_name,
                            format!(
                                "Custom pack '{pack_name}' decorator @{}",
                                dec.decorator_expr
                            ),
                        );
                    }
                }
            }
        }

        if !pack.inherits_from.is_empty() {
            let (direct, transitive) = self.collect_subclasses(
                |b_expr, b_sym| {
                    b_sym.is_some_and(|bs| match_any(bs, &pack.inherits_from, match_symbol))
                        || pack
                            .inherits_from
                            .iter()
                            .any(|pat| fnmatch_case(b_expr, pat))
                },
                &[],
            );
            for cls_id in direct.into_iter().chain(transitive) {
                self.add_ep(
                    rows,
                    Some(cls_id),
                    pack_name,
                    format!("Custom pack '{pack_name}' inherits_from match"),
                );
            }
        }
    }
}

fn resolve_requested_packs(
    packs: Option<&[String]>,
    custom_packs: &BTreeMap<String, CustomEntrypointPack>,
) -> Vec<String> {
    if let Some(p) = packs {
        return p.to_vec();
    }
    let mut all: Vec<String> = BUILTIN_PACKS.iter().map(|&s| s.to_owned()).collect();
    for name in custom_packs.keys() {
        if !all.contains(name) {
            all.push(name.clone());
        }
    }
    all
}

fn detect_entrypoints_with_custom(
    workspace: &ResolvedWorkspace,
    root: &Path,
    packs: Option<&[String]>,
    custom_packs: &BTreeMap<String, CustomEntrypointPack>,
) -> EntrypointMap {
    let requested = resolve_requested_packs(packs, custom_packs);
    if requested.is_empty() {
        return EntrypointMap::new();
    }
    let requested_set: BTreeSet<&str> = requested.iter().map(String::as_str).collect();
    let idx = EntrypointIndex::new(workspace);
    let mut rows_to_insert = EntrypointMap::new();

    if requested_set.contains("fastapi") {
        idx.detect_fastapi(&mut rows_to_insert);
    }
    if requested_set.contains("pytest") {
        idx.detect_pytest(&mut rows_to_insert);
    }
    if requested_set.contains("pydantic") {
        idx.detect_pydantic(&mut rows_to_insert);
    }
    if requested_set.contains("cli-main") {
        idx.detect_cli_main(&mut rows_to_insert);
    }
    if requested_set.contains("pyproject-scripts") {
        idx.detect_pyproject_scripts(root, &mut rows_to_insert);
    }
    if requested_set.contains("django") {
        idx.detect_django(&mut rows_to_insert);
    }
    if requested_set.contains("unittest") {
        idx.detect_unittest(&mut rows_to_insert);
    }

    for &pack_name in &requested_set {
        if let Some(custom_pack) = custom_packs.get(pack_name) {
            idx.detect_custom_pack(pack_name, custom_pack, &mut rows_to_insert);
        }
    }

    rows_to_insert
}

/// Detect framework and project entry points directly from an in-memory `ResolvedWorkspace`.
pub fn detect_entrypoints(
    workspace: &ResolvedWorkspace,
    root: &Path,
    packs: Option<&[String]>,
) -> EntrypointMap {
    let custom_packs = load_custom_entrypoint_packs(root).unwrap_or_default();
    detect_entrypoints_with_custom(workspace, root, packs, &custom_packs)
}

/// Detect framework and project entry points and update `store` (and SQLite if materialized).
pub fn populate_entrypoints(
    store: &mut FactStore,
    root: &Path,
    packs: Option<&[String]>,
) -> Result<usize, PywardError> {
    let custom_packs = load_custom_entrypoint_packs(root)?;
    let requested = resolve_requested_packs(packs, &custom_packs);
    if requested.is_empty() {
        return Ok(0);
    }

    let detected = detect_entrypoints_with_custom(
        store.workspace_or_load()?,
        root,
        Some(&requested),
        &custom_packs,
    );
    store.update_entrypoints(&requested, detected)
}
