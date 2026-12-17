use std::collections::{BTreeSet, HashMap};

use ruff_python_ast::visitor::{
    Visitor, walk_comprehension, walk_except_handler, walk_expr, walk_stmt,
};
use ruff_python_ast::{
    self as ast, CmpOp, Comprehension, Decorator, ExceptHandler, Expr, ExprCall, ExprContext,
    Number, Operator, Parameters, Stmt, UnaryOp,
};
use ruff_python_codegen::{Generator, Indentation};
use ruff_python_parser::{parse_expression, parse_module};
use ruff_source_file::{LineEnding, LineIndex, OneIndexed};
use ruff_text_size::{Ranged, TextSize};
use serde_json::{Map, Value};

use crate::error::PywardError;
use crate::models::{
    RawCallSite, RawDecorator, RawDynamicEscape, RawImport, RawInherit, RawModuleFacts,
    RawParameter, RawRef, RawSymbol, RawVarBinding, VarBindingKind,
};

/// Sorted Python 3.12 `dir(builtins)` identifiers ignored for `refs` noise reduction.
const IGNORED_BUILTINS: [&str; 157] = [
    "ArithmeticError",
    "AssertionError",
    "AttributeError",
    "BaseException",
    "BaseExceptionGroup",
    "BlockingIOError",
    "BrokenPipeError",
    "BufferError",
    "BytesWarning",
    "ChildProcessError",
    "ConnectionAbortedError",
    "ConnectionError",
    "ConnectionRefusedError",
    "ConnectionResetError",
    "DeprecationWarning",
    "EOFError",
    "Ellipsis",
    "EncodingWarning",
    "EnvironmentError",
    "Exception",
    "ExceptionGroup",
    "False",
    "FileExistsError",
    "FileNotFoundError",
    "FloatingPointError",
    "FutureWarning",
    "GeneratorExit",
    "IOError",
    "ImportError",
    "ImportWarning",
    "IndentationError",
    "IndexError",
    "InterruptedError",
    "IsADirectoryError",
    "KeyError",
    "KeyboardInterrupt",
    "LookupError",
    "MemoryError",
    "ModuleNotFoundError",
    "NameError",
    "None",
    "NotADirectoryError",
    "NotImplemented",
    "NotImplementedError",
    "OSError",
    "OverflowError",
    "PendingDeprecationWarning",
    "PermissionError",
    "ProcessLookupError",
    "RecursionError",
    "ReferenceError",
    "ResourceWarning",
    "RuntimeError",
    "RuntimeWarning",
    "StopAsyncIteration",
    "StopIteration",
    "SyntaxError",
    "SyntaxWarning",
    "SystemError",
    "SystemExit",
    "TabError",
    "TimeoutError",
    "True",
    "TypeError",
    "UnboundLocalError",
    "UnicodeDecodeError",
    "UnicodeEncodeError",
    "UnicodeError",
    "UnicodeTranslateError",
    "UnicodeWarning",
    "UserWarning",
    "ValueError",
    "Warning",
    "ZeroDivisionError",
    "__build_class__",
    "__debug__",
    "__doc__",
    "__import__",
    "__loader__",
    "__name__",
    "__package__",
    "__spec__",
    "abs",
    "aiter",
    "all",
    "anext",
    "any",
    "ascii",
    "bin",
    "bool",
    "breakpoint",
    "bytearray",
    "bytes",
    "callable",
    "chr",
    "classmethod",
    "compile",
    "complex",
    "copyright",
    "credits",
    "delattr",
    "dict",
    "dir",
    "divmod",
    "enumerate",
    "eval",
    "exec",
    "exit",
    "filter",
    "float",
    "format",
    "frozenset",
    "getattr",
    "globals",
    "hasattr",
    "hash",
    "help",
    "hex",
    "id",
    "input",
    "int",
    "isinstance",
    "issubclass",
    "iter",
    "len",
    "license",
    "list",
    "locals",
    "map",
    "max",
    "memoryview",
    "min",
    "next",
    "object",
    "oct",
    "open",
    "ord",
    "pow",
    "print",
    "property",
    "quit",
    "range",
    "repr",
    "reversed",
    "round",
    "set",
    "setattr",
    "slice",
    "sorted",
    "staticmethod",
    "str",
    "sum",
    "super",
    "tuple",
    "type",
    "vars",
    "zip",
];

fn is_ignored_builtin(name: &str) -> bool {
    IGNORED_BUILTINS.binary_search(&name).is_ok()
}

fn visibility(name: &str) -> &'static str {
    if name.starts_with("__") && !name.ends_with("__") {
        "private"
    } else if name.starts_with('_') && !name.ends_with("__") {
        "internal"
    } else {
        "public"
    }
}

fn is_dunder(name: &str) -> bool {
    name.starts_with("__") && name.ends_with("__") && name.len() > 4
}

fn line_col(index: &LineIndex, source: &str, offset: TextSize) -> (usize, usize) {
    let one_line: OneIndexed = index.line_index(offset);
    let line_start = index.line_start(one_line, source);
    let col = usize::from(offset - line_start) + 1;
    (one_line.get(), col)
}

fn unparse_expr(expr: &Expr) -> String {
    match expr {
        Expr::Subscript(sub) => {
            let value_str = unparse_expr(&sub.value);
            let slice_str = match sub.slice.as_ref() {
                Expr::Tuple(tuple) if !tuple.parenthesized => {
                    if tuple.elts.len() == 1 {
                        format!("{},", unparse_expr(&tuple.elts[0]))
                    } else {
                        tuple
                            .elts
                            .iter()
                            .map(unparse_expr)
                            .collect::<Vec<_>>()
                            .join(", ")
                    }
                }
                other => unparse_expr(other),
            };
            format!("{value_str}[{slice_str}]")
        }
        Expr::Tuple(tuple) => {
            if tuple.elts.is_empty() {
                "()".to_owned()
            } else if tuple.elts.len() == 1 {
                format!("({},)", unparse_expr(&tuple.elts[0]))
            } else {
                let inner = tuple
                    .elts
                    .iter()
                    .map(unparse_expr)
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("({inner})")
            }
        }
        Expr::BinOp(binop)
            if matches!(binop.op, Operator::BitOr)
                && (matches!(binop.left.as_ref(), Expr::Subscript(_))
                    || matches!(binop.right.as_ref(), Expr::Subscript(_))) =>
        {
            // Preserve nested Subscript normalization (e.g. `tuple[int, str] | None`).
            format!(
                "{} | {}",
                unparse_expr(&binop.left),
                unparse_expr(&binop.right)
            )
        }
        _ => {
            let indent = Indentation::default();
            Generator::new(&indent, LineEnding::Lf).expr(expr)
        }
    }
}

/// Find the byte offset of the `def`/`async`/`class` keyword after leading decorators.
fn header_start_offset(source: &str, fallback: TextSize, decorators: &[Decorator]) -> TextSize {
    let start_idx: usize = decorators
        .last()
        .map_or(fallback.into(), |d| d.range.end().into());
    let bytes = source.as_bytes();
    let mut i = start_idx.min(bytes.len());
    while i < bytes.len() {
        match bytes[i] {
            b' ' | b'\t' | b'\r' | b'\n' => i += 1,
            b'#' => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            _ => break,
        }
    }
    TextSize::try_from(i).unwrap_or(fallback)
}

fn dotted_name(expr: &Expr) -> Option<String> {
    match expr {
        Expr::Name(name) => Some(name.id.to_string()),
        Expr::Attribute(attr) => {
            let prefix = dotted_name(&attr.value)?;
            Some(format!("{prefix}.{}", attr.attr.as_str()))
        }
        _ => None,
    }
}

fn is_overload_decorator(dec: &Decorator) -> bool {
    let target = match &dec.expression {
        Expr::Call(call) => call.func.as_ref(),
        other => other,
    };
    dotted_name(target).is_some_and(|dotted| dotted == "overload" || dotted.ends_with(".overload"))
}

fn extract_literal_value(expr: &Expr) -> Option<Value> {
    match expr {
        Expr::StringLiteral(s) => Some(Value::String(s.value.to_str().to_owned())),
        Expr::BooleanLiteral(b) => Some(Value::Bool(b.value)),
        Expr::NoneLiteral(_) => Some(Value::Null),
        Expr::NumberLiteral(num) => match &num.value {
            Number::Int(i) => {
                if let Some(v) = i.as_i64() {
                    Some(Value::from(v))
                } else {
                    i.as_u64().map(Value::from)
                }
            }
            Number::Float(f) => serde_json::Number::from_f64(*f).map(Value::Number),
            Number::Complex { .. } => None,
        },
        Expr::List(list) => {
            let mut items = Vec::with_capacity(list.elts.len());
            for elt in &list.elts {
                items.push(extract_literal_value(elt)?);
            }
            Some(Value::Array(items))
        }
        Expr::Tuple(tuple) => {
            let mut items = Vec::with_capacity(tuple.elts.len());
            for elt in &tuple.elts {
                items.push(extract_literal_value(elt)?);
            }
            Some(Value::Array(items))
        }
        _ => None,
    }
}

fn contains_string_or_fstring(expr: &Expr) -> bool {
    match expr {
        Expr::FString(_) | Expr::StringLiteral(_) => true,
        Expr::BinOp(binop) if matches!(binop.op, Operator::Add) => {
            contains_string_or_fstring(&binop.left) || contains_string_or_fstring(&binop.right)
        }
        _ => false,
    }
}

fn classify_arg_expr(expr: &Expr) -> Value {
    match expr {
        Expr::FString(_) => serde_json::json!({
            "kind": "fstring",
            "expr": unparse_expr(expr),
        }),
        Expr::BinOp(binop)
            if matches!(binop.op, Operator::Add) && contains_string_or_fstring(expr) =>
        {
            serde_json::json!({
                "kind": "str_concat",
                "expr": unparse_expr(expr),
            })
        }
        Expr::BinOp(binop)
            if matches!(binop.op, Operator::Mod) && contains_string_or_fstring(&binop.left) =>
        {
            serde_json::json!({
                "kind": "str_format",
                "expr": unparse_expr(expr),
            })
        }
        Expr::Call(call)
            if matches!(
                call.func.as_ref(),
                Expr::Attribute(attr)
                    if attr.attr.as_str() == "format"
                        && contains_string_or_fstring(&attr.value)
            ) =>
        {
            serde_json::json!({
                "kind": "str_format",
                "expr": unparse_expr(expr),
            })
        }
        Expr::Starred(_) => serde_json::json!({
            "kind": "starred",
            "expr": unparse_expr(expr),
        }),
        _ => {
            if let Some(lit) = extract_literal_value(expr) {
                serde_json::json!({
                    "kind": "literal",
                    "value": lit,
                })
            } else if let Expr::Name(name) = expr {
                serde_json::json!({
                    "kind": "name",
                    "expr": name.id.as_str(),
                })
            } else if matches!(expr, Expr::Call(_)) {
                serde_json::json!({
                    "kind": "call",
                    "expr": unparse_expr(expr),
                })
            } else {
                serde_json::json!({
                    "kind": "other",
                    "expr": unparse_expr(expr),
                })
            }
        }
    }
}

fn is_main_guard(test: &Expr) -> bool {
    let Expr::Compare(cmp) = test else {
        return false;
    };
    if cmp.ops.len() != 1 || cmp.operands.len() != 2 || !matches!(cmp.ops[0], CmpOp::Eq) {
        return false;
    }
    let left = &cmp.operands[0];
    let right = &cmp.operands[1];
    let is_name_eq_main = |a: &Expr, b: &Expr| -> bool {
        matches!(a, Expr::Name(n) if n.id.as_str() == "__name__")
            && matches!(b, Expr::StringLiteral(s) if s.value.to_str() == "__main__")
    };
    is_name_eq_main(left, right) || is_name_eq_main(right, left)
}

fn summarize_decorator_args(call: &ExprCall) -> String {
    let mut pos_args = Vec::with_capacity(call.arguments.args.len());
    for arg in &call.arguments.args {
        if let Some(val) = extract_literal_value(arg) {
            pos_args.push(val);
        } else {
            pos_args.push(Value::String(unparse_expr(arg)));
        }
    }
    let mut kw_args = Map::new();
    for kw in &call.arguments.keywords {
        let Some(arg_name) = &kw.arg else {
            continue;
        };
        let val = extract_literal_value(&kw.value)
            .unwrap_or_else(|| Value::String(unparse_expr(&kw.value)));
        kw_args.insert(arg_name.to_string(), val);
    }
    serde_json::json!({
        "args": pos_args,
        "kwargs": kw_args,
    })
    .to_string()
}

pub(crate) fn primary_annotation_from_str(raw: &str) -> Option<String> {
    if let Ok(parsed) = parse_expression(raw) {
        unwrap_primary_annotation_expr(parsed.expr())
    } else {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_owned())
        }
    }
}

fn unwrap_primary_annotation_expr(expr: &Expr) -> Option<String> {
    if let Expr::StringLiteral(s) = expr {
        return primary_annotation_from_str(s.value.to_str());
    }

    if let Expr::Subscript(sub) = expr {
        let base_dotted = dotted_name(&sub.value);
        let base_tail = base_dotted.as_deref().and_then(|d| d.rsplit('.').next());
        if matches!(base_tail, Some("Optional" | "Annotated")) {
            if let Expr::Tuple(tuple) = sub.slice.as_ref()
                && let Some(first) = tuple.elts.first()
            {
                return unwrap_primary_annotation_expr(first);
            }
            return unwrap_primary_annotation_expr(&sub.slice);
        }
        if base_tail == Some("Union")
            && let Expr::Tuple(tuple) = sub.slice.as_ref()
        {
            for elt in &tuple.elts {
                if matches!(elt, Expr::NoneLiteral(_)) {
                    continue;
                }
                return unwrap_primary_annotation_expr(elt);
            }
        }
        return Some(dotted_name(&sub.value).unwrap_or_else(|| unparse_expr(expr)));
    }

    if let Expr::BinOp(binop) = expr
        && matches!(binop.op, Operator::BitOr)
    {
        let left_is_none = matches!(binop.left.as_ref(), Expr::NoneLiteral(_));
        let right_is_none = matches!(binop.right.as_ref(), Expr::NoneLiteral(_));
        if left_is_none {
            return unwrap_primary_annotation_expr(&binop.right);
        }
        if right_is_none {
            return unwrap_primary_annotation_expr(&binop.left);
        }
        return unwrap_primary_annotation_expr(&binop.left);
    }

    Some(dotted_name(expr).unwrap_or_else(|| unparse_expr(expr)))
}

struct AllExtractResult {
    has_explicit: bool,
    has_dynamic: bool,
    names: Vec<String>,
    dynamic_locs: Vec<(usize, usize)>,
}

fn collect_str_elts(value_node: &Expr) -> Option<Vec<String>> {
    let elts = match value_node {
        Expr::List(l) => &l.elts,
        Expr::Tuple(t) => &t.elts,
        Expr::Set(s) => &s.elts,
        _ => return None,
    };
    let mut collected = Vec::with_capacity(elts.len());
    for elt in elts {
        let Expr::StringLiteral(s) = elt else {
            return None;
        };
        collected.push(s.value.to_str().to_owned());
    }
    Some(collected)
}

fn extract_all_from_module_body(
    body: &[Stmt],
    line_index: &LineIndex,
    source: &str,
) -> AllExtractResult {
    let mut has_explicit = false;
    let mut has_dynamic = false;
    let mut names = Vec::new();
    let mut dynamic_locs = Vec::new();

    for stmt in body {
        match stmt {
            Stmt::Assign(assign) => {
                let targets_all = assign
                    .targets
                    .iter()
                    .any(|t| matches!(t, Expr::Name(n) if n.id.as_str() == "__all__"));
                if targets_all {
                    if let Some(lit) = collect_str_elts(&assign.value) {
                        has_explicit = true;
                        names.extend(lit);
                    } else {
                        has_dynamic = true;
                        dynamic_locs.push(line_col(line_index, source, stmt.range().start()));
                    }
                }
            }
            Stmt::AnnAssign(ann_assign) => {
                if matches!(ann_assign.target.as_ref(), Expr::Name(n) if n.id.as_str() == "__all__")
                    && let Some(val) = &ann_assign.value
                {
                    if let Some(lit) = collect_str_elts(val) {
                        has_explicit = true;
                        names.extend(lit);
                    } else {
                        has_dynamic = true;
                        dynamic_locs.push(line_col(line_index, source, stmt.range().start()));
                    }
                }
            }
            Stmt::AugAssign(aug_assign) => {
                if matches!(aug_assign.target.as_ref(), Expr::Name(n) if n.id.as_str() == "__all__")
                {
                    if let Some(lit) = collect_str_elts(&aug_assign.value) {
                        has_explicit = true;
                        names.extend(lit);
                    } else {
                        has_dynamic = true;
                        dynamic_locs.push(line_col(line_index, source, stmt.range().start()));
                    }
                }
            }
            Stmt::Expr(expr_stmt) => {
                if let Expr::Call(call) = expr_stmt.value.as_ref()
                    && let Expr::Attribute(attr) = call.func.as_ref()
                    && matches!(attr.value.as_ref(), Expr::Name(n) if n.id.as_str() == "__all__")
                    && matches!(attr.attr.as_str(), "append" | "extend")
                {
                    has_dynamic = true;
                    dynamic_locs.push(line_col(line_index, source, stmt.range().start()));
                }
            }
            _ => {}
        }
    }

    AllExtractResult {
        has_explicit,
        has_dynamic,
        names,
        dynamic_locs,
    }
}

/// Resolve a Python relative import (`level`, `rel_mod`) against `module_id`.
pub fn resolve_relative_module(
    module_id: &str,
    is_package: bool,
    level: u32,
    rel_mod: Option<&str>,
) -> String {
    if level == 0 {
        return rel_mod.unwrap_or("").to_owned();
    }
    let parts: Vec<&str> = if module_id.is_empty() {
        Vec::new()
    } else {
        module_id.split('.').collect()
    };
    let trim_raw = if is_package { level - 1 } else { level };
    let trim = usize::try_from(trim_raw).unwrap_or(usize::MAX);
    let base_parts: &[&str] = if trim == 0 {
        &parts
    } else if trim >= parts.len() {
        &[]
    } else {
        &parts[..parts.len() - trim]
    };

    let mut joined = base_parts.join(".");
    if let Some(rm) = rel_mod
        && !rm.is_empty()
    {
        if joined.is_empty() {
            rm.clone_into(&mut joined);
        } else {
            joined.push('.');
            joined.push_str(rm);
        }
    }
    joined
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum PreassignTag {
    Function,
    Class,
    Variable,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct NodeKey {
    start: TextSize,
    end: TextSize,
    tag: PreassignTag,
}

struct ScopeCandidate<'a> {
    key: NodeKey,
    qname: String,
    is_overload: bool,
    child_kind: CandidateChild<'a>,
}

enum CandidateChild<'a> {
    None,
    Class(&'a [Stmt]),
    Function(&'a [Stmt]),
}

fn collect_scope_statements<'a>(
    stmts: &'a [Stmt],
    direct_only_marker: bool,
    out: &mut Vec<(&'a Stmt, bool)>,
) {
    for stmt in stmts {
        out.push((stmt, direct_only_marker));
        match stmt {
            Stmt::If(stmt_if) => {
                collect_scope_statements(&stmt_if.body, false, out);
                for clause in &stmt_if.elif_else_clauses {
                    collect_scope_statements(&clause.body, false, out);
                }
            }
            Stmt::For(stmt_for) => {
                collect_scope_statements(&stmt_for.body, false, out);
                collect_scope_statements(&stmt_for.orelse, false, out);
            }
            Stmt::While(stmt_while) => {
                collect_scope_statements(&stmt_while.body, false, out);
                collect_scope_statements(&stmt_while.orelse, false, out);
            }
            Stmt::With(stmt_with) => {
                collect_scope_statements(&stmt_with.body, false, out);
            }
            Stmt::Try(stmt_try) => {
                collect_scope_statements(&stmt_try.body, false, out);
                for handler in &stmt_try.handlers {
                    let ExceptHandler::ExceptHandler(h) = handler;
                    collect_scope_statements(&h.body, false, out);
                }
                collect_scope_statements(&stmt_try.orelse, false, out);
                collect_scope_statements(&stmt_try.finalbody, false, out);
            }
            Stmt::Match(stmt_match) => {
                for case in &stmt_match.cases {
                    collect_scope_statements(&case.body, false, out);
                }
            }
            _ => {}
        }
    }
}

fn collect_target_names(target: &Expr, out: &mut BTreeSet<String>) {
    match target {
        Expr::Name(name) => {
            out.insert(name.id.to_string());
        }
        Expr::Tuple(t) => {
            for elt in &t.elts {
                collect_target_names(elt, out);
            }
        }
        Expr::List(l) => {
            for elt in &l.elts {
                collect_target_names(elt, out);
            }
        }
        Expr::Starred(s) => {
            collect_target_names(&s.value, out);
        }
        _ => {}
    }
}

struct LocalCollector<'a> {
    root_range: ruff_text_size::TextRange,
    locals: BTreeSet<String>,
    excluded: BTreeSet<String>,
    globals: BTreeSet<String>,
    nonlocals: BTreeSet<String>,
    _marker: std::marker::PhantomData<&'a ()>,
}

impl<'a> Visitor<'a> for LocalCollector<'a> {
    fn visit_stmt(&mut self, stmt: &'a Stmt) {
        match stmt {
            Stmt::FunctionDef(fn_def) => {
                if fn_def.range == self.root_range {
                    for inner in &fn_def.body {
                        self.visit_stmt(inner);
                    }
                } else {
                    self.locals.insert(fn_def.name.to_string());
                }
            }
            Stmt::ClassDef(cls_def) => {
                self.locals.insert(cls_def.name.to_string());
            }
            Stmt::Global(g) => {
                for name in &g.names {
                    self.globals.insert(name.to_string());
                    self.excluded.insert(name.to_string());
                }
            }
            Stmt::Nonlocal(n) => {
                for name in &n.names {
                    self.nonlocals.insert(name.to_string());
                    self.excluded.insert(name.to_string());
                }
            }
            Stmt::Import(imp) => {
                for alias in &imp.names {
                    let bound = alias.asname.as_ref().map_or_else(
                        || {
                            alias
                                .name
                                .as_str()
                                .split('.')
                                .next()
                                .unwrap_or("")
                                .to_owned()
                        },
                        std::string::ToString::to_string,
                    );
                    self.excluded.insert(bound);
                }
            }
            Stmt::ImportFrom(imp) => {
                for alias in &imp.names {
                    if alias.name.as_str() != "*" {
                        let bound = alias.asname.as_ref().map_or_else(
                            || alias.name.to_string(),
                            std::string::ToString::to_string,
                        );
                        self.excluded.insert(bound);
                    }
                }
            }
            Stmt::Assign(assign) => {
                for target in &assign.targets {
                    collect_target_names(target, &mut self.locals);
                }
                self.visit_expr(&assign.value);
            }
            Stmt::AugAssign(aug) => {
                collect_target_names(&aug.target, &mut self.locals);
                self.visit_expr(&aug.value);
            }
            Stmt::AnnAssign(ann) => {
                collect_target_names(&ann.target, &mut self.locals);
                if let Some(val) = &ann.value {
                    self.visit_expr(val);
                }
            }
            Stmt::For(stmt_for) => {
                collect_target_names(&stmt_for.target, &mut self.locals);
                walk_stmt(self, stmt);
            }
            Stmt::With(stmt_with) => {
                for item in &stmt_with.items {
                    if let Some(opt_vars) = &item.optional_vars {
                        collect_target_names(opt_vars, &mut self.locals);
                    }
                }
                walk_stmt(self, stmt);
            }
            _ => walk_stmt(self, stmt),
        }
    }

    fn visit_expr(&mut self, expr: &'a Expr) {
        if let Expr::Named(named) = expr {
            collect_target_names(&named.target, &mut self.locals);
            self.visit_expr(&named.value);
        } else {
            walk_expr(self, expr);
        }
    }

    fn visit_except_handler(&mut self, except_handler: &'a ExceptHandler) {
        let ExceptHandler::ExceptHandler(h) = except_handler;
        if let Some(name) = &h.name {
            self.locals.insert(name.to_string());
        }
        walk_except_handler(self, except_handler);
    }

    fn visit_comprehension(&mut self, comprehension: &'a Comprehension) {
        collect_target_names(&comprehension.target, &mut self.locals);
        walk_comprehension(self, comprehension);
    }
}

struct CollectedLocals {
    locals: BTreeSet<String>,
    globals: BTreeSet<String>,
    nonlocals: BTreeSet<String>,
}

fn collect_local_bindings(fn_def: &ast::StmtFunctionDef) -> CollectedLocals {
    let mut locals = BTreeSet::new();
    for p in &fn_def.parameters.posonlyargs {
        locals.insert(p.parameter.name.to_string());
    }
    for p in &fn_def.parameters.args {
        locals.insert(p.parameter.name.to_string());
    }
    for p in &fn_def.parameters.kwonlyargs {
        locals.insert(p.parameter.name.to_string());
    }
    if let Some(vararg) = &fn_def.parameters.vararg {
        locals.insert(vararg.name.to_string());
    }
    if let Some(kwarg) = &fn_def.parameters.kwarg {
        locals.insert(kwarg.name.to_string());
    }

    let mut collector = LocalCollector {
        root_range: fn_def.range,
        locals,
        excluded: BTreeSet::new(),
        globals: BTreeSet::new(),
        nonlocals: BTreeSet::new(),
        _marker: std::marker::PhantomData,
    };
    for stmt in &fn_def.body {
        collector.visit_stmt(stmt);
    }
    CollectedLocals {
        locals: collector
            .locals
            .difference(&collector.excluded)
            .cloned()
            .collect(),
        globals: collector.globals,
        nonlocals: collector.nonlocals,
    }
}

struct ScopeFrame {
    symbol_id: String,
    qual_prefix: String,
    kind: &'static str,
    local_vars: BTreeSet<String>,
    global_vars: BTreeSet<String>,
    nonlocal_vars: BTreeSet<String>,
    is_method: bool,
    is_async: bool,
    loop_depth: usize,
}

struct FactVisitor<'a> {
    module_id: &'a str,
    is_package: bool,
    source: &'a str,
    line_index: &'a LineIndex,
    facts: RawModuleFacts,
    explicit_all_set: BTreeSet<String>,
    scope_stack: Vec<ScopeFrame>,
    type_checking_depth: usize,
    typing_module_aliases: BTreeSet<String>,
    type_checking_aliases: BTreeSet<String>,
    used_symbol_ids: BTreeSet<String>,
    node_symbol_ids: HashMap<NodeKey, String>,
    symbol_id_counters: HashMap<String, usize>,
}

impl<'a> FactVisitor<'a> {
    fn new(
        module_id: &'a str,
        is_package: bool,
        source: &'a str,
        line_index: &'a LineIndex,
        facts: RawModuleFacts,
        explicit_all_set: BTreeSet<String>,
    ) -> Self {
        let mut typing_module_aliases = BTreeSet::new();
        typing_module_aliases.insert("typing".to_owned());
        let mut type_checking_aliases = BTreeSet::new();
        type_checking_aliases.insert("TYPE_CHECKING".to_owned());
        let mut used_symbol_ids = BTreeSet::new();
        used_symbol_ids.insert(module_id.to_owned());

        Self {
            module_id,
            is_package,
            source,
            line_index,
            facts,
            explicit_all_set,
            scope_stack: vec![ScopeFrame {
                symbol_id: module_id.to_owned(),
                qual_prefix: String::new(),
                kind: "module",
                local_vars: BTreeSet::new(),
                global_vars: BTreeSet::new(),
                nonlocal_vars: BTreeSet::new(),
                is_method: false,
                is_async: false,
                loop_depth: 0,
            }],
            type_checking_depth: 0,
            typing_module_aliases,
            type_checking_aliases,
            used_symbol_ids,
            node_symbol_ids: HashMap::new(),
            symbol_id_counters: HashMap::new(),
        }
    }

    fn allocate_unique_symbol_id(&mut self, base_id: &str, prefer_bare: bool) -> String {
        if prefer_bare && !self.used_symbol_ids.contains(base_id) {
            self.used_symbol_ids.insert(base_id.to_owned());
            return base_id.to_owned();
        }
        let mut idx = self
            .symbol_id_counters
            .get(base_id)
            .copied()
            .unwrap_or(1)
            .saturating_add(1)
            .max(2);
        while self.used_symbol_ids.contains(&format!("{base_id}#{idx}")) {
            idx += 1;
        }
        self.symbol_id_counters.insert(base_id.to_owned(), idx);
        let sym_id = format!("{base_id}#{idx}");
        self.used_symbol_ids.insert(sym_id.clone());
        sym_id
    }

    fn preassign_symbol_ids(&mut self, body: &[Stmt]) {
        self.scan_body_symbol_ids(body, "", true);
    }

    fn scan_body_symbol_ids(&mut self, stmts: &[Stmt], qual_prefix: &str, top_level: bool) {
        let mut scoped_stmts = Vec::new();
        collect_scope_statements(stmts, true, &mut scoped_stmts);

        let mut candidates: Vec<ScopeCandidate<'_>> = Vec::new();
        let mut has_non_overload = BTreeSet::new();

        for (stmt, is_direct_stmt) in scoped_stmts {
            match stmt {
                Stmt::FunctionDef(fn_def) => {
                    let qname = if qual_prefix.is_empty() {
                        fn_def.name.to_string()
                    } else {
                        format!("{qual_prefix}.{}", fn_def.name.as_str())
                    };
                    let is_ov = fn_def.decorator_list.iter().any(is_overload_decorator);
                    if !is_ov {
                        has_non_overload.insert(qname.clone());
                    }
                    candidates.push(ScopeCandidate {
                        key: NodeKey {
                            start: fn_def.range.start(),
                            end: fn_def.range.end(),
                            tag: PreassignTag::Function,
                        },
                        qname,
                        is_overload: is_ov,
                        child_kind: CandidateChild::Function(&fn_def.body),
                    });
                }
                Stmt::ClassDef(cls_def) => {
                    let qname = if qual_prefix.is_empty() {
                        cls_def.name.to_string()
                    } else {
                        format!("{qual_prefix}.{}", cls_def.name.as_str())
                    };
                    has_non_overload.insert(qname.clone());
                    candidates.push(ScopeCandidate {
                        key: NodeKey {
                            start: cls_def.range.start(),
                            end: cls_def.range.end(),
                            tag: PreassignTag::Class,
                        },
                        qname,
                        is_overload: false,
                        child_kind: CandidateChild::Class(&cls_def.body),
                    });
                }
                Stmt::Assign(assign) if top_level && is_direct_stmt => {
                    for target in &assign.targets {
                        if let Expr::Name(name_node) = target {
                            let qname = name_node.id.to_string();
                            has_non_overload.insert(qname.clone());
                            candidates.push(ScopeCandidate {
                                key: NodeKey {
                                    start: name_node.range.start(),
                                    end: name_node.range.end(),
                                    tag: PreassignTag::Variable,
                                },
                                qname,
                                is_overload: false,
                                child_kind: CandidateChild::None,
                            });
                        }
                    }
                }
                Stmt::AnnAssign(ann_assign) if top_level && is_direct_stmt => {
                    if let Expr::Name(name_node) = ann_assign.target.as_ref() {
                        let qname = name_node.id.to_string();
                        has_non_overload.insert(qname.clone());
                        candidates.push(ScopeCandidate {
                            key: NodeKey {
                                start: name_node.range.start(),
                                end: name_node.range.end(),
                                tag: PreassignTag::Variable,
                            },
                            qname,
                            is_overload: false,
                            child_kind: CandidateChild::None,
                        });
                    }
                }
                _ => {}
            }
        }

        let mut canonical_claimed = BTreeSet::new();
        for cand in candidates {
            let base_id = format!("{}:{}", self.module_id, cand.qname);
            let prefer_bare = (!cand.is_overload || !has_non_overload.contains(&cand.qname))
                && !canonical_claimed.contains(&base_id)
                && !self.used_symbol_ids.contains(&base_id);

            let sym_id = if prefer_bare {
                canonical_claimed.insert(base_id.clone());
                self.allocate_unique_symbol_id(&base_id, true)
            } else {
                self.allocate_unique_symbol_id(&base_id, false)
            };

            self.node_symbol_ids.insert(cand.key, sym_id.clone());

            let child_qual = sym_id.split_once(':').map_or("", |(_, rest)| rest);
            match cand.child_kind {
                CandidateChild::Class(inner) | CandidateChild::Function(inner) => {
                    self.scan_body_symbol_ids(inner, child_qual, false);
                }
                CandidateChild::None => {}
            }
        }
    }

    fn current_scope(&self) -> &ScopeFrame {
        self.scope_stack
            .last()
            .expect("invariant: scope_stack always contains module root")
    }

    fn current_scope_mut(&mut self) -> &mut ScopeFrame {
        self.scope_stack
            .last_mut()
            .expect("invariant: scope_stack always contains module root")
    }

    fn is_top_level_scope(&self) -> bool {
        self.scope_stack.len() == 1
    }

    fn enclosing_callable_symbol_id(&self) -> Option<String> {
        self.scope_stack
            .iter()
            .rev()
            .find(|f| matches!(f.kind, "function" | "async_function" | "method"))
            .map(|f| f.symbol_id.clone())
    }

    fn enclosing_non_module_symbol_id(&self) -> Option<String> {
        if self.scope_stack.len() > 1 {
            Some(self.current_scope().symbol_id.clone())
        } else {
            None
        }
    }

    fn is_local_var(&self, root_name: &str) -> bool {
        for frame in self.scope_stack.iter().rev() {
            if matches!(frame.kind, "function" | "async_function" | "method") {
                if frame.is_method && matches!(root_name, "self" | "cls") {
                    return false;
                }
                if frame.local_vars.contains(root_name) {
                    return true;
                }
            }
        }
        false
    }

    fn enclosing_class_symbol_id(&self) -> Option<String> {
        self.scope_stack
            .iter()
            .rev()
            .find(|f| f.kind == "class")
            .map(|f| f.symbol_id.clone())
    }

    fn target_binding_scope(&self, name: &str) -> Option<String> {
        let cur = self.current_scope();
        if matches!(cur.kind, "module" | "class") || cur.local_vars.contains(name) {
            return Some(cur.symbol_id.clone());
        }
        if cur.global_vars.contains(name) {
            return Some(self.module_id.to_owned());
        }
        if cur.nonlocal_vars.contains(name) {
            for frame in self.scope_stack.iter().rev().skip(1) {
                if matches!(frame.kind, "function" | "async_function" | "method")
                    && frame.local_vars.contains(name)
                {
                    return Some(frame.symbol_id.clone());
                }
            }
        }
        None
    }

    fn emit_var_binding(
        &mut self,
        scope_symbol_id: String,
        name: String,
        kind: VarBindingKind,
        expr: Option<String>,
    ) {
        self.facts.var_bindings.push(RawVarBinding {
            scope_symbol_id,
            name,
            kind,
            expr,
        });
    }

    fn constructor_call_expr(&self, value: &Expr) -> Option<String> {
        let Expr::Call(call) = value else {
            return None;
        };
        let dotted = dotted_name(&call.func)?;
        let root = dotted.split('.').next().unwrap_or("");
        if self.is_local_var(root) {
            return None;
        }
        Some(dotted)
    }

    fn record_target_binding(&mut self, target: &Expr, ctor_expr: Option<&str>) {
        match target {
            Expr::Name(name_node) => {
                let name = name_node.id.as_str();
                if let Some(scope_id) = self.target_binding_scope(name) {
                    if scope_id == self.current_scope().symbol_id
                        && let Some(ctor) = ctor_expr
                    {
                        self.emit_var_binding(
                            scope_id,
                            name.to_owned(),
                            VarBindingKind::Constructor,
                            Some(ctor.to_owned()),
                        );
                    } else {
                        self.emit_var_binding(
                            scope_id,
                            name.to_owned(),
                            VarBindingKind::Unknown,
                            None,
                        );
                    }
                }
            }
            Expr::Attribute(attr)
                if matches!(attr.value.as_ref(), Expr::Name(n) if n.id.as_str() == "self")
                    && self.scope_stack.iter().rev().any(|f| f.is_method) =>
            {
                if let Some(cls_id) = self.enclosing_class_symbol_id() {
                    let attr_name = attr.attr.to_string();
                    if let Some(ctor) = ctor_expr {
                        self.emit_var_binding(
                            cls_id,
                            attr_name,
                            VarBindingKind::Constructor,
                            Some(ctor.to_owned()),
                        );
                    } else {
                        self.emit_var_binding(cls_id, attr_name, VarBindingKind::Unknown, None);
                    }
                }
            }
            _ => {
                let mut names = BTreeSet::new();
                collect_target_names(target, &mut names);
                for name in names {
                    if let Some(scope_id) = self.target_binding_scope(&name) {
                        self.emit_var_binding(scope_id, name, VarBindingKind::Unknown, None);
                    }
                }
            }
        }
    }

    fn is_type_checking_expr(&self, test: &Expr) -> (bool, bool) {
        let mut inverted = false;
        let inner = match test {
            Expr::UnaryOp(u) if matches!(u.op, UnaryOp::Not) => {
                inverted = true;
                u.operand.as_ref()
            }
            other => other,
        };

        if let Expr::Name(name) = inner
            && self.type_checking_aliases.contains(name.id.as_str())
        {
            return (true, inverted);
        }
        if let Expr::Attribute(attr) = inner
            && let Expr::Name(val) = attr.value.as_ref()
            && self.typing_module_aliases.contains(val.id.as_str())
            && attr.attr.as_str() == "TYPE_CHECKING"
        {
            return (true, inverted);
        }
        (false, false)
    }

    fn compute_is_exported(&self, name: &str, vis: &str, top_level: bool) -> bool {
        if !top_level {
            return false;
        }
        if self.facts.has_explicit_all {
            return self.explicit_all_set.contains(name);
        }
        vis == "public" && !is_dunder(name)
    }

    fn emit_ref(
        &mut self,
        raw_expr: String,
        ref_kind: &str,
        line: usize,
        col: usize,
        target_expr: Option<String>,
        is_local_root: bool,
    ) {
        let from_symbol_id = self.current_scope().symbol_id.clone();
        self.facts.refs.push(RawRef {
            from_module_id: self.module_id.to_owned(),
            from_symbol_id,
            raw_expr,
            ref_kind: ref_kind.to_owned(),
            line,
            col,
            target_expr,
            is_local_root,
        });
    }

    fn visit_annotation_expr(&mut self, ann: Option<&Expr>) {
        let Some(ann_expr) = ann else {
            return;
        };
        if let Expr::StringLiteral(s) = ann_expr {
            let Ok(parsed) = parse_expression(s.value.to_str()) else {
                return;
            };
            let str_src = s.value.to_str();
            let sub_index = LineIndex::from_source_text(str_src);
            self.visit_annotation_node_inner(parsed.expr(), &sub_index, str_src);
            return;
        }
        self.visit_annotation_node_inner(ann_expr, self.line_index, self.source);
    }

    fn visit_annotation_node_inner(
        &mut self,
        node: &Expr,
        active_index: &LineIndex,
        active_source: &str,
    ) {
        if let Expr::StringLiteral(s) = node {
            let raw = s.value.to_str();
            if let Ok(parsed) = parse_expression(raw) {
                let sub_index = LineIndex::from_source_text(raw);
                self.visit_annotation_node_inner(parsed.expr(), &sub_index, raw);
            }
            return;
        }

        if let Some(dotted) = dotted_name(node) {
            let root = dotted.split('.').next().unwrap_or("");
            if !dotted.contains('.') && is_ignored_builtin(root) {
                return;
            }
            let (line, col) = line_col(active_index, active_source, node.range().start());
            let is_local = self.is_local_var(root);
            self.emit_ref(
                dotted.clone(),
                "annotation",
                line,
                col,
                Some(dotted),
                is_local,
            );
            return;
        }

        match node {
            Expr::Subscript(sub) => {
                self.visit_annotation_node_inner(&sub.value, active_index, active_source);
                self.visit_annotation_node_inner(&sub.slice, active_index, active_source);
            }
            Expr::BinOp(b) => {
                self.visit_annotation_node_inner(&b.left, active_index, active_source);
                self.visit_annotation_node_inner(&b.right, active_index, active_source);
            }
            Expr::UnaryOp(u) => {
                self.visit_annotation_node_inner(&u.operand, active_index, active_source);
            }
            Expr::BoolOp(b) => {
                for val in &b.values {
                    self.visit_annotation_node_inner(val, active_index, active_source);
                }
            }
            Expr::Tuple(t) => {
                for elt in &t.elts {
                    self.visit_annotation_node_inner(elt, active_index, active_source);
                }
            }
            Expr::List(l) => {
                for elt in &l.elts {
                    self.visit_annotation_node_inner(elt, active_index, active_source);
                }
            }
            Expr::Set(s) => {
                for elt in &s.elts {
                    self.visit_annotation_node_inner(elt, active_index, active_source);
                }
            }
            Expr::Dict(d) => {
                for item in &d.items {
                    if let Some(k) = &item.key {
                        self.visit_annotation_node_inner(k, active_index, active_source);
                    }
                    self.visit_annotation_node_inner(&item.value, active_index, active_source);
                }
            }
            Expr::Call(c) => {
                self.visit_annotation_node_inner(&c.func, active_index, active_source);
                for arg in &c.arguments.args {
                    self.visit_annotation_node_inner(arg, active_index, active_source);
                }
                for kw in &c.arguments.keywords {
                    self.visit_annotation_node_inner(&kw.value, active_index, active_source);
                }
            }
            Expr::If(if_expr) => {
                self.visit_annotation_node_inner(&if_expr.test, active_index, active_source);
                self.visit_annotation_node_inner(&if_expr.body, active_index, active_source);
                self.visit_annotation_node_inner(&if_expr.orelse, active_index, active_source);
            }
            Expr::Slice(s) => {
                if let Some(l) = &s.lower {
                    self.visit_annotation_node_inner(l, active_index, active_source);
                }
                if let Some(u) = &s.upper {
                    self.visit_annotation_node_inner(u, active_index, active_source);
                }
                if let Some(st) = &s.step {
                    self.visit_annotation_node_inner(st, active_index, active_source);
                }
            }
            Expr::Starred(s) => {
                self.visit_annotation_node_inner(&s.value, active_index, active_source);
            }
            _ => {}
        }
    }

    fn record_decorators(&mut self, target_symbol_id: &str, decorators: &'a [Decorator]) {
        for dec in decorators {
            let dec_expr = &dec.expression;
            let expr_str = unparse_expr(dec_expr);
            let (is_call, target_node, arg_summary_json) = match dec_expr {
                Expr::Call(call) => (true, call.func.as_ref(), summarize_decorator_args(call)),
                other => (false, other, "{}".to_owned()),
            };
            let dotted = dotted_name(target_node);
            let (root_name, attr_name) = if let Some(ref d) = dotted {
                let mut parts = d.split('.');
                let root = parts.next().unwrap_or("").to_owned();
                let tail = d.rsplit('.').next();
                let attr = if d.contains('.') {
                    tail.map(ToOwned::to_owned)
                } else {
                    None
                };
                (root, attr)
            } else {
                let root = expr_str
                    .split('.')
                    .next()
                    .unwrap_or("")
                    .split('(')
                    .next()
                    .unwrap_or("")
                    .to_owned();
                (root, None)
            };
            let (line, col) = line_col(self.line_index, self.source, dec_expr.range().start());
            self.facts.decorators.push(RawDecorator {
                target_symbol_id: target_symbol_id.to_owned(),
                decorator_expr: expr_str,
                root_name,
                attr_name,
                is_call,
                arg_summary_json,
                line,
                col,
                target_expr: dotted,
            });
            self.visit_expr(dec_expr);
        }
    }

    fn record_parameters(&mut self, symbol_id: &str, params: &'a Parameters) {
        let mut ordered: Vec<(&'static str, &ast::Parameter, Option<&Expr>)> = Vec::new();
        for p in &params.posonlyargs {
            ordered.push(("posonly", &p.parameter, p.default.as_deref()));
        }
        for p in &params.args {
            ordered.push(("arg", &p.parameter, p.default.as_deref()));
        }
        if let Some(vararg) = &params.vararg {
            ordered.push(("vararg", vararg, None));
        }
        for p in &params.kwonlyargs {
            ordered.push(("kwonly", &p.parameter, p.default.as_deref()));
        }
        if let Some(kwarg) = &params.kwarg {
            ordered.push(("kwarg", kwarg, None));
        }

        for (pos, (kind, arg_node, default_node)) in ordered.into_iter().enumerate() {
            let ann_expr = arg_node.annotation.as_deref().map(unparse_expr);
            let primary_ann = arg_node
                .annotation
                .as_deref()
                .and_then(unwrap_primary_annotation_expr);
            let default_expr = default_node.map(unparse_expr);
            let default_call_expr = match default_node {
                Some(Expr::Call(call)) => dotted_name(&call.func),
                _ => None,
            };
            let (line, col) = line_col(self.line_index, self.source, arg_node.name.range.start());

            self.facts.parameters.push(RawParameter {
                symbol_id: symbol_id.to_owned(),
                name: arg_node.name.to_string(),
                position: pos,
                kind: kind.to_owned(),
                annotation_expr: ann_expr,
                primary_annotation_expr: primary_ann,
                default_expr,
                default_call_expr,
                line,
                col,
            });
            self.visit_annotation_expr(arg_node.annotation.as_deref());
            if let Some(def) = default_node {
                self.visit_expr(def);
            }
        }
    }

    fn check_dynamic_call(&mut self, call: &ExprCall) {
        let sym_id = self.enclosing_non_module_symbol_id();
        let Some(dotted) = dotted_name(&call.func) else {
            return;
        };
        let (line, col) = line_col(self.line_index, self.source, call.range().start());

        if dotted == "getattr" {
            let hint = call.arguments.args.get(1).and_then(|arg| match arg {
                Expr::StringLiteral(s) => Some(s.value.to_str().to_owned()),
                _ => None,
            });
            self.facts.dynamic_escapes.push(RawDynamicEscape {
                module_id: self.module_id.to_owned(),
                symbol_id: sym_id,
                kind: "getattr".to_owned(),
                target_hint: hint,
                line,
                col,
            });
        } else if matches!(dotted.as_str(), "importlib.import_module" | "__import__") {
            let hint = call.arguments.args.first().and_then(|arg| match arg {
                Expr::StringLiteral(s) => Some(s.value.to_str().to_owned()),
                _ => None,
            });
            self.facts.dynamic_escapes.push(RawDynamicEscape {
                module_id: self.module_id.to_owned(),
                symbol_id: sym_id,
                kind: "importlib".to_owned(),
                target_hint: hint,
                line,
                col,
            });
        } else if matches!(dotted.as_str(), "globals" | "locals") {
            self.facts.dynamic_escapes.push(RawDynamicEscape {
                module_id: self.module_id.to_owned(),
                symbol_id: sym_id,
                kind: "globals_locals".to_owned(),
                target_hint: None,
                line,
                col,
            });
        } else if matches!(dotted.as_str(), "exec" | "eval") {
            self.facts.dynamic_escapes.push(RawDynamicEscape {
                module_id: self.module_id.to_owned(),
                symbol_id: sym_id,
                kind: "exec_eval".to_owned(),
                target_hint: None,
                line,
                col,
            });
        }
    }

    fn visit_class_def(&mut self, cls: &'a ast::StmtClassDef) {
        let top_level = self.is_top_level_scope();
        let parent_symbol_id = self.current_scope().symbol_id.clone();
        let qual = if self.current_scope().qual_prefix.is_empty() {
            cls.name.to_string()
        } else {
            format!("{}.{}", self.current_scope().qual_prefix, cls.name.as_str())
        };
        let key = NodeKey {
            start: cls.range.start(),
            end: cls.range.end(),
            tag: PreassignTag::Class,
        };
        let sym_id = match self.node_symbol_ids.get(&key).cloned() {
            Some(id) => id,
            None => self.allocate_unique_symbol_id(&format!("{}:{qual}", self.module_id), true),
        };
        let vis = visibility(cls.name.as_str());
        let header_offset =
            header_start_offset(self.source, cls.range.start(), &cls.decorator_list);
        let (line, col) = line_col(self.line_index, self.source, header_offset);
        let (end_line, end_col) = line_col(self.line_index, self.source, cls.range.end());

        self.facts.symbols.push(RawSymbol {
            id: sym_id.clone(),
            module_id: self.module_id.to_owned(),
            parent_symbol_id: Some(parent_symbol_id),
            name: cls.name.to_string(),
            kind: "class".to_owned(),
            visibility: vis.to_owned(),
            is_exported: self.compute_is_exported(cls.name.as_str(), vis, top_level),
            line,
            col,
            end_line,
            end_col,
            is_top_level: top_level,
            is_async: false,
            return_annotation_expr: None,
        });

        self.record_decorators(&sym_id, &cls.decorator_list);
        if let Some(arguments) = &cls.arguments {
            for (pos, base) in arguments.args.iter().enumerate() {
                let (b_line, b_col) = line_col(self.line_index, self.source, base.range().start());
                self.facts.inherits.push(RawInherit {
                    class_symbol_id: sym_id.clone(),
                    base_expr: unparse_expr(base),
                    position: pos,
                    line: b_line,
                    col: b_col,
                });
                self.visit_expr(base);
            }
            for kw in &arguments.keywords {
                self.visit_expr(&kw.value);
            }
        }

        self.scope_stack.push(ScopeFrame {
            symbol_id: sym_id,
            qual_prefix: qual,
            kind: "class",
            local_vars: BTreeSet::new(),
            global_vars: BTreeSet::new(),
            nonlocal_vars: BTreeSet::new(),
            is_method: false,
            is_async: false,
            loop_depth: 0,
        });
        for stmt in &cls.body {
            self.visit_stmt(stmt);
        }
        self.scope_stack.pop();
    }

    fn visit_function_def(&mut self, fn_def: &'a ast::StmtFunctionDef) {
        let top_level = self.is_top_level_scope();
        let is_method = self.current_scope().kind == "class";
        let is_async = fn_def.is_async;
        let kind = if is_method {
            "method"
        } else if is_async {
            "async_function"
        } else {
            "function"
        };
        let parent_symbol_id = self.current_scope().symbol_id.clone();
        let qual = if self.current_scope().qual_prefix.is_empty() {
            fn_def.name.to_string()
        } else {
            format!(
                "{}.{}",
                self.current_scope().qual_prefix,
                fn_def.name.as_str()
            )
        };
        let key = NodeKey {
            start: fn_def.range.start(),
            end: fn_def.range.end(),
            tag: PreassignTag::Function,
        };
        let sym_id = match self.node_symbol_ids.get(&key).cloned() {
            Some(id) => id,
            None => self.allocate_unique_symbol_id(&format!("{}:{qual}", self.module_id), true),
        };
        let vis = visibility(fn_def.name.as_str());
        let ret_ann_expr = fn_def.returns.as_deref().map(unparse_expr);
        let header_offset =
            header_start_offset(self.source, fn_def.range.start(), &fn_def.decorator_list);
        let (line, col) = line_col(self.line_index, self.source, header_offset);
        let (end_line, end_col) = line_col(self.line_index, self.source, fn_def.range.end());

        self.facts.symbols.push(RawSymbol {
            id: sym_id.clone(),
            module_id: self.module_id.to_owned(),
            parent_symbol_id: Some(parent_symbol_id),
            name: fn_def.name.to_string(),
            kind: kind.to_owned(),
            visibility: vis.to_owned(),
            is_exported: self.compute_is_exported(fn_def.name.as_str(), vis, top_level),
            line,
            col,
            end_line,
            end_col,
            is_top_level: top_level,
            is_async,
            return_annotation_expr: ret_ann_expr,
        });

        let collected = collect_local_bindings(fn_def);
        self.scope_stack.push(ScopeFrame {
            symbol_id: sym_id.clone(),
            qual_prefix: qual,
            kind,
            local_vars: collected.locals,
            global_vars: collected.globals,
            nonlocal_vars: collected.nonlocals,
            is_method,
            is_async,
            loop_depth: 0,
        });
        self.record_decorators(&sym_id, &fn_def.decorator_list);
        self.record_parameters(&sym_id, &fn_def.parameters);
        self.visit_annotation_expr(fn_def.returns.as_deref());

        for stmt in &fn_def.body {
            self.visit_stmt(stmt);
        }
        self.scope_stack.pop();
    }
}

impl<'a> Visitor<'a> for FactVisitor<'a> {
    fn visit_stmt(&mut self, stmt: &'a Stmt) {
        match stmt {
            Stmt::If(stmt_if) => {
                if self.is_top_level_scope() && is_main_guard(&stmt_if.test) {
                    self.facts.has_main_guard = true;
                }
                let (is_tc, inverted) = self.is_type_checking_expr(&stmt_if.test);
                if !is_tc {
                    walk_stmt(self, stmt);
                    return;
                }
                self.visit_expr(&stmt_if.test);
                if inverted {
                    for s in &stmt_if.body {
                        self.visit_stmt(s);
                    }
                    self.type_checking_depth += 1;
                    for clause in &stmt_if.elif_else_clauses {
                        if let Some(test) = &clause.test {
                            self.visit_expr(test);
                        }
                        for s in &clause.body {
                            self.visit_stmt(s);
                        }
                    }
                    self.type_checking_depth -= 1;
                } else {
                    self.type_checking_depth += 1;
                    for s in &stmt_if.body {
                        self.visit_stmt(s);
                    }
                    self.type_checking_depth -= 1;
                    for clause in &stmt_if.elif_else_clauses {
                        if let Some(test) = &clause.test {
                            self.visit_expr(test);
                        }
                        for s in &clause.body {
                            self.visit_stmt(s);
                        }
                    }
                }
            }
            Stmt::For(stmt_for) => {
                self.record_target_binding(&stmt_for.target, None);
                self.visit_expr(&stmt_for.target);
                self.visit_expr(&stmt_for.iter);
                self.current_scope_mut().loop_depth += 1;
                for s in &stmt_for.body {
                    self.visit_stmt(s);
                }
                for s in &stmt_for.orelse {
                    self.visit_stmt(s);
                }
                self.current_scope_mut().loop_depth -= 1;
            }
            Stmt::With(stmt_with) => {
                for item in &stmt_with.items {
                    if let Some(opt_vars) = &item.optional_vars {
                        if let Expr::Name(name_node) = opt_vars.as_ref()
                            && let Some(ctor) = self.constructor_call_expr(&item.context_expr)
                            && let Some(scope_id) = self.target_binding_scope(name_node.id.as_str())
                        {
                            if scope_id == self.current_scope().symbol_id {
                                self.emit_var_binding(
                                    scope_id,
                                    name_node.id.to_string(),
                                    VarBindingKind::WithConstructor,
                                    Some(ctor),
                                );
                            } else {
                                self.emit_var_binding(
                                    scope_id,
                                    name_node.id.to_string(),
                                    VarBindingKind::Unknown,
                                    None,
                                );
                            }
                        } else {
                            self.record_target_binding(opt_vars, None);
                        }
                    }
                }
                walk_stmt(self, stmt);
            }
            Stmt::While(stmt_while) => {
                self.current_scope_mut().loop_depth += 1;
                self.visit_expr(&stmt_while.test);
                for s in &stmt_while.body {
                    self.visit_stmt(s);
                }
                for s in &stmt_while.orelse {
                    self.visit_stmt(s);
                }
                self.current_scope_mut().loop_depth -= 1;
            }
            Stmt::Import(imp) => {
                let in_sym = self.enclosing_non_module_symbol_id();
                let enclosing_fn = self.enclosing_callable_symbol_id();
                let is_tc = self.type_checking_depth > 0;
                let is_lazy = imp.is_lazy || enclosing_fn.is_some();
                let (line, col) = line_col(self.line_index, self.source, imp.range.start());

                for alias in &imp.names {
                    let alias_name = alias.name.as_str();
                    let bound = alias.asname.as_ref().map_or_else(
                        || alias_name.split('.').next().unwrap_or("").to_owned(),
                        std::string::ToString::to_string,
                    );
                    if alias_name == "typing" {
                        self.typing_module_aliases.insert(bound.clone());
                    }
                    let is_redundant = alias
                        .asname
                        .as_ref()
                        .is_some_and(|a| a.as_str() == alias_name);
                    self.facts.imports.push(RawImport {
                        from_module_id: self.module_id.to_owned(),
                        to_module_id: alias_name.to_owned(),
                        imported_name: None,
                        alias: bound,
                        is_type_checking: is_tc,
                        is_lazy,
                        in_symbol_id: in_sym.clone(),
                        line,
                        col,
                        is_redundant_alias: is_redundant,
                    });
                }
            }
            Stmt::ImportFrom(imp) => {
                let in_sym = self.enclosing_non_module_symbol_id();
                let enclosing_fn = self.enclosing_callable_symbol_id();
                let is_tc = self.type_checking_depth > 0;
                let is_lazy = imp.is_lazy || enclosing_fn.is_some();
                let rel_mod = imp.module.as_ref().map(ast::Identifier::as_str);
                let target_mod =
                    resolve_relative_module(self.module_id, self.is_package, imp.level, rel_mod);
                let (line, col) = line_col(self.line_index, self.source, imp.range.start());

                for alias in &imp.names {
                    let alias_name = alias.name.as_str();
                    if alias_name == "*" {
                        self.facts.imports.push(RawImport {
                            from_module_id: self.module_id.to_owned(),
                            to_module_id: target_mod.clone(),
                            imported_name: Some("*".to_owned()),
                            alias: "*".to_owned(),
                            is_type_checking: is_tc,
                            is_lazy,
                            in_symbol_id: in_sym.clone(),
                            line,
                            col,
                            is_redundant_alias: false,
                        });
                        self.facts.dynamic_escapes.push(RawDynamicEscape {
                            module_id: self.module_id.to_owned(),
                            symbol_id: in_sym.clone(),
                            kind: "wildcard_import".to_owned(),
                            target_hint: if target_mod.is_empty() {
                                None
                            } else {
                                Some(target_mod.clone())
                            },
                            line,
                            col,
                        });
                        continue;
                    }

                    let bound = alias
                        .asname
                        .as_ref()
                        .map_or_else(|| alias_name.to_owned(), std::string::ToString::to_string);
                    if target_mod == "typing" && alias_name == "TYPE_CHECKING" {
                        self.type_checking_aliases.insert(bound.clone());
                    }
                    let is_redundant = alias
                        .asname
                        .as_ref()
                        .is_some_and(|a| a.as_str() == alias_name);

                    self.facts.imports.push(RawImport {
                        from_module_id: self.module_id.to_owned(),
                        to_module_id: target_mod.clone(),
                        imported_name: Some(alias_name.to_owned()),
                        alias: bound,
                        is_type_checking: is_tc,
                        is_lazy,
                        in_symbol_id: in_sym.clone(),
                        line,
                        col,
                        is_redundant_alias: is_redundant,
                    });
                }
            }
            Stmt::ClassDef(cls) => self.visit_class_def(cls),
            Stmt::FunctionDef(fn_def) => self.visit_function_def(fn_def),
            Stmt::Assign(assign) => {
                if self.is_top_level_scope() {
                    let (end_line, end_col) =
                        line_col(self.line_index, self.source, assign.range.end());
                    for target in &assign.targets {
                        if let Expr::Name(name_node) = target {
                            let key = NodeKey {
                                start: name_node.range.start(),
                                end: name_node.range.end(),
                                tag: PreassignTag::Variable,
                            };
                            if let Some(sym_id) = self.node_symbol_ids.get(&key).cloned() {
                                let vis = visibility(name_node.id.as_str());
                                let (line, col) =
                                    line_col(self.line_index, self.source, name_node.range.start());
                                self.facts.symbols.push(RawSymbol {
                                    id: sym_id,
                                    module_id: self.module_id.to_owned(),
                                    parent_symbol_id: Some(self.module_id.to_owned()),
                                    name: name_node.id.to_string(),
                                    kind: "variable".to_owned(),
                                    visibility: vis.to_owned(),
                                    is_exported: self.compute_is_exported(
                                        name_node.id.as_str(),
                                        vis,
                                        true,
                                    ),
                                    line,
                                    col,
                                    end_line,
                                    end_col,
                                    is_top_level: true,
                                    is_async: false,
                                    return_annotation_expr: None,
                                });
                            }
                        }
                    }
                }
                let ctor_expr = self.constructor_call_expr(&assign.value);
                for target in &assign.targets {
                    self.record_target_binding(target, ctor_expr.as_deref());
                }
                self.visit_expr(&assign.value);
                for target in &assign.targets {
                    if !matches!(target, Expr::Name(_)) {
                        self.visit_expr(target);
                    }
                }
            }
            Stmt::AugAssign(aug_assign) => {
                self.record_target_binding(&aug_assign.target, None);
                walk_stmt(self, stmt);
            }
            Stmt::AnnAssign(ann_assign) => {
                if self.is_top_level_scope()
                    && let Expr::Name(name_node) = ann_assign.target.as_ref()
                {
                    let key = NodeKey {
                        start: name_node.range.start(),
                        end: name_node.range.end(),
                        tag: PreassignTag::Variable,
                    };
                    if let Some(sym_id) = self.node_symbol_ids.get(&key).cloned() {
                        let vis = visibility(name_node.id.as_str());
                        let (line, col) =
                            line_col(self.line_index, self.source, name_node.range.start());
                        let (end_line, end_col) =
                            line_col(self.line_index, self.source, ann_assign.range.end());
                        self.facts.symbols.push(RawSymbol {
                            id: sym_id,
                            module_id: self.module_id.to_owned(),
                            parent_symbol_id: Some(self.module_id.to_owned()),
                            name: name_node.id.to_string(),
                            kind: "variable".to_owned(),
                            visibility: vis.to_owned(),
                            is_exported: self.compute_is_exported(name_node.id.as_str(), vis, true),
                            line,
                            col,
                            end_line,
                            end_col,
                            is_top_level: true,
                            is_async: false,
                            return_annotation_expr: None,
                        });
                    }
                }
                let primary_ann = unwrap_primary_annotation_expr(&ann_assign.annotation);
                match ann_assign.target.as_ref() {
                    Expr::Name(name_node) => {
                        if let Some(scope_id) = self.target_binding_scope(name_node.id.as_str()) {
                            if scope_id == self.current_scope().symbol_id
                                && let Some(ann) = primary_ann
                            {
                                self.emit_var_binding(
                                    scope_id,
                                    name_node.id.to_string(),
                                    VarBindingKind::Annotation,
                                    Some(ann),
                                );
                            } else {
                                self.emit_var_binding(
                                    scope_id,
                                    name_node.id.to_string(),
                                    VarBindingKind::Unknown,
                                    None,
                                );
                            }
                        }
                    }
                    Expr::Attribute(attr)
                        if matches!(attr.value.as_ref(), Expr::Name(n) if n.id.as_str() == "self")
                            && self.scope_stack.iter().rev().any(|f| f.is_method) =>
                    {
                        if let Some(cls_id) = self.enclosing_class_symbol_id() {
                            if let Some(ann) = primary_ann {
                                self.emit_var_binding(
                                    cls_id,
                                    attr.attr.to_string(),
                                    VarBindingKind::Annotation,
                                    Some(ann),
                                );
                            } else {
                                self.emit_var_binding(
                                    cls_id,
                                    attr.attr.to_string(),
                                    VarBindingKind::Unknown,
                                    None,
                                );
                            }
                        }
                    }
                    other => self.record_target_binding(other, None),
                }
                self.visit_annotation_expr(Some(&ann_assign.annotation));
                if let Some(val) = &ann_assign.value {
                    self.visit_expr(val);
                }
                if !matches!(ann_assign.target.as_ref(), Expr::Name(_)) {
                    self.visit_expr(&ann_assign.target);
                }
            }
            _ => walk_stmt(self, stmt),
        }
    }

    fn visit_expr(&mut self, expr: &'a Expr) {
        match expr {
            Expr::Call(call) => {
                self.check_dynamic_call(call);
                let (line, col) = line_col(self.line_index, self.source, call.range().start());
                let dotted = dotted_name(&call.func);
                let (raw_call_expr, target_expr, is_local_root) = if let Some(ref d) = dotted {
                    let root = d.split('.').next().unwrap_or("");
                    let local_root = self.is_local_var(root);
                    self.emit_ref(d.clone(), "call", line, col, Some(d.clone()), local_root);
                    (d.clone(), Some(d.clone()), local_root)
                } else {
                    let raw = unparse_expr(&call.func);
                    self.emit_ref(raw.clone(), "call", line, col, None, false);
                    self.visit_expr(&call.func);
                    (raw, None, false)
                };

                let pos_args: Vec<Value> =
                    call.arguments.args.iter().map(classify_arg_expr).collect();
                let mut kwargs = Map::new();
                for kw in &call.arguments.keywords {
                    if let Some(arg) = &kw.arg {
                        kwargs.insert(arg.to_string(), classify_arg_expr(&kw.value));
                    }
                }
                let in_loop = self.current_scope().loop_depth > 0;
                let in_async = self.current_scope().is_async;
                let from_symbol_id = self.current_scope().symbol_id.clone();

                self.facts.call_sites.push(RawCallSite {
                    from_module_id: self.module_id.to_owned(),
                    from_symbol_id,
                    raw_expr: raw_call_expr,
                    arg_count: call.arguments.args.len() + call.arguments.keywords.len(),
                    pos_args_json: Value::Array(pos_args).to_string(),
                    kwargs_json: Value::Object(kwargs).to_string(),
                    in_loop,
                    in_async,
                    line,
                    col,
                    target_expr,
                    is_local_root,
                });

                for arg in &call.arguments.args {
                    self.visit_expr(arg);
                }
                for kw in &call.arguments.keywords {
                    self.visit_expr(&kw.value);
                }
            }
            Expr::Attribute(attr) => {
                if !matches!(attr.ctx, ExprContext::Load) {
                    self.visit_expr(&attr.value);
                    return;
                }
                if let Some(dotted) = dotted_name(expr) {
                    let root = dotted.split('.').next().unwrap_or("");
                    let (line, col) = line_col(self.line_index, self.source, attr.range.start());
                    let is_local = self.is_local_var(root);
                    self.emit_ref(
                        dotted.clone(),
                        "attribute",
                        line,
                        col,
                        Some(dotted),
                        is_local,
                    );
                    return;
                }
                self.visit_expr(&attr.value);
            }
            Expr::Name(name) => {
                if !matches!(name.ctx, ExprContext::Load) {
                    return;
                }
                let ident = name.id.as_str();
                if self.is_local_var(ident) || is_ignored_builtin(ident) {
                    return;
                }
                let (line, col) = line_col(self.line_index, self.source, name.range.start());
                self.emit_ref(
                    ident.to_owned(),
                    "load",
                    line,
                    col,
                    Some(ident.to_owned()),
                    false,
                );
            }
            Expr::ListComp(comp) => {
                self.visit_expr(&comp.elt);
                for comp_gen in &comp.generators {
                    self.visit_comprehension(comp_gen);
                }
            }
            Expr::SetComp(comp) => {
                self.visit_expr(&comp.elt);
                for comp_gen in &comp.generators {
                    self.visit_comprehension(comp_gen);
                }
            }
            Expr::Generator(comp) => {
                self.visit_expr(&comp.elt);
                for comp_gen in &comp.generators {
                    self.visit_comprehension(comp_gen);
                }
            }
            Expr::DictComp(comp) => {
                if let Some(key) = &comp.key {
                    self.visit_expr(key);
                }
                self.visit_expr(&comp.value);
                for comp_gen in &comp.generators {
                    self.visit_comprehension(comp_gen);
                }
            }
            Expr::Named(named) => {
                let ctor_expr = self.constructor_call_expr(&named.value);
                self.record_target_binding(&named.target, ctor_expr.as_deref());
                walk_expr(self, expr);
            }
            _ => walk_expr(self, expr),
        }
    }

    fn visit_except_handler(&mut self, except_handler: &'a ExceptHandler) {
        let ExceptHandler::ExceptHandler(h) = except_handler;
        if let Some(name) = &h.name
            && let Some(scope_id) = self.target_binding_scope(name.as_str())
        {
            self.emit_var_binding(scope_id, name.to_string(), VarBindingKind::Unknown, None);
        }
        walk_except_handler(self, except_handler);
    }

    fn visit_comprehension(&mut self, comprehension: &'a Comprehension) {
        self.record_target_binding(&comprehension.target, None);
        walk_comprehension(self, comprehension);
    }
}

/// Parse `source` and extract Pass 1 per-file facts.
pub fn extract_file_facts(
    file_path: &str,
    source: &str,
    module_id: &str,
    is_package: bool,
    content_hash: &str,
) -> Result<RawModuleFacts, PywardError> {
    let parsed = parse_module(source).map_err(|err| PywardError::Parse {
        file_path: file_path.to_owned(),
        message: err.to_string(),
    })?;
    let line_index = LineIndex::from_source_text(source);
    let body = &parsed.syntax().body;

    let all_res = extract_all_from_module_body(body, &line_index, source);
    let lines: Vec<&str> = source.lines().collect();
    let end_line = lines.len().max(1);
    let end_col = lines.last().map_or(1, |last| last.chars().count() + 1);

    let mut facts = RawModuleFacts {
        module_id: module_id.to_owned(),
        file_path: file_path.to_owned(),
        is_package,
        content_hash: content_hash.to_owned(),
        has_explicit_all: all_res.has_explicit,
        has_dynamic_all: all_res.has_dynamic,
        has_main_guard: false,
        explicit_all_names: all_res.names.clone(),
        symbols: Vec::new(),
        imports: Vec::new(),
        inherits: Vec::new(),
        decorators: Vec::new(),
        parameters: Vec::new(),
        refs: Vec::new(),
        call_sites: Vec::new(),
        dynamic_escapes: Vec::new(),
        var_bindings: Vec::new(),
    };

    let mod_name = module_id.rsplit('.').next().unwrap_or(module_id);
    facts.symbols.push(RawSymbol {
        id: module_id.to_owned(),
        module_id: module_id.to_owned(),
        parent_symbol_id: None,
        name: mod_name.to_owned(),
        kind: "module".to_owned(),
        visibility: visibility(mod_name).to_owned(),
        is_exported: false,
        line: 1,
        col: 1,
        end_line,
        end_col,
        is_top_level: false,
        is_async: false,
        return_annotation_expr: None,
    });

    for (dyn_line, dyn_col) in all_res.dynamic_locs {
        facts.dynamic_escapes.push(RawDynamicEscape {
            module_id: module_id.to_owned(),
            symbol_id: None,
            kind: "dynamic_all".to_owned(),
            target_hint: Some("__all__".to_owned()),
            line: dyn_line,
            col: dyn_col,
        });
    }

    let explicit_all_set: BTreeSet<String> = all_res.names.into_iter().collect();
    let mut visitor = FactVisitor::new(
        module_id,
        is_package,
        source,
        &line_index,
        facts,
        explicit_all_set,
    );
    visitor.preassign_symbol_ids(body);
    for stmt in body {
        visitor.visit_stmt(stmt);
    }

    Ok(visitor.facts)
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    reason = "test fixtures unwrap setup and assertions"
)]
mod tests {
    use std::collections::BTreeSet;

    use proptest::prelude::*;

    use super::{extract_file_facts, resolve_relative_module};

    proptest! {
        #[test]
        fn proptest_resolve_relative_module_invariants(
            parts in prop::collection::vec("[a-z]{1,6}", 1..5),
            is_package in any::<bool>(),
            level in 0u32..8,
            rel_mod in prop::option::of("[a-z]{1,6}(\\.[a-z]{1,6}){0,2}"),
        ) {
            let module_id = parts.join(".");
            let resolved = resolve_relative_module(&module_id, is_package, level, rel_mod.as_deref());
            prop_assert!(!resolved.starts_with('.'));
            prop_assert!(!resolved.ends_with('.'));
            prop_assert!(!resolved.contains(".."));
            if level == 0 {
                prop_assert_eq!(resolved, rel_mod.unwrap_or_default());
            }
        }
    }

    #[test]
    fn nested_conditional_symbols_and_overload_dedup_have_unique_ids() {
        let source = r"
from typing import overload

@overload
def f(x: int) -> int: ...

@overload
def f(x: str) -> str: ...

def f(x):
    return x

def a(flag):
    if flag:
        def helper():
            class Inner:
                def run(self):
                    pass

def b(flag):
    if flag:
        def helper():
            class Inner:
                def run(self):
                    pass
";
        let facts = extract_file_facts("example.py", source, "example", false, "hash1").unwrap();
        let ids: Vec<&str> = facts.symbols.iter().map(|s| s.id.as_str()).collect();
        let unique: BTreeSet<&str> = ids.iter().copied().collect();
        assert_eq!(
            ids.len(),
            unique.len(),
            "symbol IDs must never collide: {ids:?}"
        );
        assert!(ids.contains(&"example:f"));
        assert!(ids.contains(&"example:f#2"));
        assert!(ids.contains(&"example:f#3"));
        assert!(ids.contains(&"example:a.helper.Inner.run"));
        assert!(ids.contains(&"example:b.helper.Inner.run"));
    }

    #[test]
    fn type_checking_main_guard_all_and_dynamic_escapes() {
        let source = r#"
from typing import TYPE_CHECKING as TC

__all__ = ["PublicCls"]

if TC:
    import mod_tc
else:
    import mod_rt

if not TC:
    import mod_rt2
else:
    import mod_tc2

class PublicCls:
    pass

async def worker(items: list["PublicCls"]) -> int:
    for item in items:
        getattr(item, "run")()
    return 1

if __name__ == "__main__":
    worker([])
"#;
        let facts = extract_file_facts("pkg/mod.py", source, "pkg.mod", false, "h").unwrap();
        assert!(facts.has_explicit_all);
        assert!(facts.has_main_guard);
        assert_eq!(facts.explicit_all_names, vec!["PublicCls"]);

        let tc_flags: Vec<(&str, bool)> = facts
            .imports
            .iter()
            .filter(|i| i.to_module_id.starts_with("mod_"))
            .map(|i| (i.to_module_id.as_str(), i.is_type_checking))
            .collect();
        assert_eq!(
            tc_flags,
            vec![
                ("mod_tc", true),
                ("mod_rt", false),
                ("mod_rt2", false),
                ("mod_tc2", true),
            ]
        );
        assert!(facts.call_sites.iter().any(|c| c.in_loop && c.in_async));
        assert!(
            facts
                .dynamic_escapes
                .iter()
                .any(|d| d.kind == "getattr" && d.target_hint.as_deref() == Some("run"))
        );
    }
}
