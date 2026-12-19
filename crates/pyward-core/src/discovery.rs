use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};

use crate::error::PywardError;
use crate::globmatch::{fnmatch_case, match_path_glob};
use crate::models::ResolvedWorkspace;

/// Directories always excluded during workspace Python file discovery.
pub const DEFAULT_EXCLUDED_DIRS: [&str; 15] = [
    ".git",
    ".hg",
    ".svn",
    ".venv",
    "venv",
    "env",
    "__pycache__",
    ".pyward",
    ".pytest_cache",
    ".ruff_cache",
    ".mypy_cache",
    "build",
    "dist",
    "node_modules",
    "target",
];

/// Python source module discovered in the workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredModule {
    pub module_id: String,
    pub file_path: String,
    pub abs_path: PathBuf,
    pub is_package: bool,
}

/// Custom named entry-point pack declared under `[tool.pyward.entrypoint_packs]`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CustomEntrypointPack {
    pub modules: Vec<String>,
    pub symbols: Vec<String>,
    pub decorators: Vec<String>,
    pub inherits_from: Vec<String>,
}

/// Project-level discovery configuration read from `pyproject.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProjectConfig {
    pub source_roots: Vec<PathBuf>,
    pub exclude: Vec<String>,
    pub uv_workspace_members: Vec<PathBuf>,
    pub entrypoint_packs: BTreeMap<String, CustomEntrypointPack>,
}

fn read_toml_string_list(val: Option<&toml::Value>) -> Vec<String> {
    let Some(val) = val else {
        return Vec::new();
    };
    if let Some(s) = val.as_str() {
        return vec![s.to_owned()];
    }
    val.as_array().map_or_default(|arr| {
        arr.iter()
            .filter_map(toml::Value::as_str)
            .map(ToOwned::to_owned)
            .collect()
    })
}

fn read_toml_string_list_strict(
    val: &toml::Value,
    context: &str,
) -> Result<Vec<String>, PywardError> {
    if let Some(s) = val.as_str() {
        return Ok(vec![s.to_owned()]);
    }
    if let Some(arr) = val.as_array() {
        let mut out = Vec::with_capacity(arr.len());
        for item in arr {
            let Some(s) = item.as_str() else {
                return Err(PywardError::RuleValidation(format!(
                    "{context} must be a string or list of strings."
                )));
            };
            out.push(s.to_owned());
        }
        return Ok(out);
    }
    Err(PywardError::RuleValidation(format!(
        "{context} must be a string or list of strings."
    )))
}

fn parse_custom_entrypoint_packs(
    pyward_tbl: &toml::Table,
) -> Result<BTreeMap<String, CustomEntrypointPack>, PywardError> {
    const ALLOWED_KEYS: [&str; 4] = ["decorators", "modules", "symbols", "inherits_from"];

    let Some(ep_val) = pyward_tbl.get("entrypoint_packs") else {
        return Ok(BTreeMap::new());
    };
    let Some(ep_tbl) = ep_val.as_table() else {
        return Err(PywardError::RuleValidation(
            "[tool.pyward.entrypoint_packs] in pyproject.toml must be a table.".to_owned(),
        ));
    };

    let mut packs = BTreeMap::new();
    for (pack_name, raw_pack) in ep_tbl {
        let ctx = format!("[tool.pyward.entrypoint_packs.{pack_name}]");
        if raw_pack.is_str() || raw_pack.is_array() {
            let decorators = read_toml_string_list_strict(raw_pack, &ctx)?;
            packs.insert(
                pack_name.clone(),
                CustomEntrypointPack {
                    decorators,
                    ..CustomEntrypointPack::default()
                },
            );
            continue;
        }
        let Some(pack_tbl) = raw_pack.as_table() else {
            return Err(PywardError::RuleValidation(format!(
                "{ctx} must be a decorator list or a table with optional keys {ALLOWED_KEYS:?}."
            )));
        };
        let unknown: Vec<&str> = pack_tbl
            .keys()
            .map(String::as_str)
            .filter(|k| !ALLOWED_KEYS.contains(k))
            .collect();
        if !unknown.is_empty() {
            return Err(PywardError::RuleValidation(format!(
                "{ctx}: unknown keys {unknown:?}. Allowed keys: {ALLOWED_KEYS:?}."
            )));
        }
        let decorators = match pack_tbl.get("decorators") {
            Some(v) => read_toml_string_list_strict(v, &format!("{ctx}.decorators"))?,
            None => Vec::new(),
        };
        let modules = match pack_tbl.get("modules") {
            Some(v) => read_toml_string_list_strict(v, &format!("{ctx}.modules"))?,
            None => Vec::new(),
        };
        let symbols = match pack_tbl.get("symbols") {
            Some(v) => read_toml_string_list_strict(v, &format!("{ctx}.symbols"))?,
            None => Vec::new(),
        };
        let inherits_from = match pack_tbl.get("inherits_from") {
            Some(v) => read_toml_string_list_strict(v, &format!("{ctx}.inherits_from"))?,
            None => Vec::new(),
        };
        packs.insert(
            pack_name.clone(),
            CustomEntrypointPack {
                modules,
                symbols,
                decorators,
                inherits_from,
            },
        );
    }
    Ok(packs)
}

/// Load custom `[tool.pyward.entrypoint_packs]` definitions from `root/pyproject.toml`.
pub fn load_custom_entrypoint_packs(
    root: &Path,
) -> Result<BTreeMap<String, CustomEntrypointPack>, PywardError> {
    let pyproject = root.join("pyproject.toml");
    let Ok(text) = fs::read_to_string(pyproject) else {
        return Ok(BTreeMap::new());
    };
    let Ok(doc) = text.parse::<toml::Table>() else {
        return Ok(BTreeMap::new());
    };
    let Some(pyward_tbl) = doc
        .get("tool")
        .and_then(toml::Value::as_table)
        .and_then(|tool| tool.get("pyward"))
        .and_then(toml::Value::as_table)
    else {
        return Ok(BTreeMap::new());
    };
    parse_custom_entrypoint_packs(pyward_tbl)
}

/// Load optional `[tool.pyward]` and `[tool.uv.workspace]` settings from `root/pyproject.toml`.
pub fn load_project_config(root: &Path) -> ProjectConfig {
    let pyproject = root.join("pyproject.toml");
    let Ok(text) = fs::read_to_string(pyproject) else {
        return ProjectConfig::default();
    };
    let Ok(doc) = text.parse::<toml::Table>() else {
        return ProjectConfig::default();
    };
    let Some(toml::Value::Table(tool)) = doc.get("tool") else {
        return ProjectConfig::default();
    };
    let pyward_tbl = tool.get("pyward").and_then(toml::Value::as_table);
    let uv_members = tool
        .get("uv")
        .and_then(toml::Value::as_table)
        .and_then(|uv| uv.get("workspace"))
        .and_then(toml::Value::as_table)
        .map_or_default(|ws| {
            read_toml_string_list(ws.get("members"))
                .into_iter()
                .filter(|m| !m.contains('*'))
                .map(PathBuf::from)
                .collect()
        });
    ProjectConfig {
        source_roots: pyward_tbl.map_or_default(|tbl| {
            read_toml_string_list(tbl.get("source_roots"))
                .into_iter()
                .map(PathBuf::from)
                .collect()
        }),
        exclude: pyward_tbl.map_or_default(|tbl| read_toml_string_list(tbl.get("exclude"))),
        uv_workspace_members: uv_members,
        entrypoint_packs: pyward_tbl
            .and_then(|tbl| parse_custom_entrypoint_packs(tbl).ok())
            .unwrap_or_default(),
    }
}

fn is_excluded_name(name: &str) -> bool {
    name.starts_with('.') || DEFAULT_EXCLUDED_DIRS.contains(&name) || name.ends_with(".egg-info")
}

fn matches_exclude_patterns(rel_posix: &str, is_dir: bool, patterns: &[String]) -> bool {
    let parts: Vec<&str> = rel_posix.split('/').collect();
    for raw in patterns {
        let norm = raw
            .trim()
            .trim_start_matches("./")
            .trim_start_matches('/')
            .trim_end_matches('/');
        if norm.is_empty() {
            continue;
        }
        if !norm.contains('/') {
            if parts.iter().any(|part| fnmatch_case(part, norm)) {
                return true;
            }
            continue;
        }
        if match_path_glob(rel_posix, norm) {
            return true;
        }
        if is_dir
            && let Some(dir_prefix) = norm.strip_suffix("/**")
            && !dir_prefix.is_empty()
            && match_path_glob(rel_posix, dir_prefix)
        {
            return true;
        }
    }
    false
}

fn load_gitignore_patterns(root: &Path) -> Vec<String> {
    let gitignore = root.join(".gitignore");
    let Ok(text) = fs::read_to_string(gitignore) else {
        return Vec::new();
    };
    text.lines()
        .filter_map(|raw_line| {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with('#') || line.starts_with('!') {
                None
            } else {
                Some(line.to_owned())
            }
        })
        .collect()
}

fn matches_gitignore(rel_posix: &str, is_dir: bool, patterns: &[String]) -> bool {
    let parts: Vec<&str> = rel_posix.split('/').collect();
    for raw_pattern in patterns {
        let dir_only = raw_pattern.ends_with('/');
        let pattern = raw_pattern.trim_end_matches('/');
        if dir_only && !is_dir {
            let clean_dir = pattern.trim_start_matches('/');
            if parts.len() > 1
                && parts[..parts.len() - 1]
                    .iter()
                    .any(|part| fnmatch_case(part, clean_dir))
            {
                return true;
            }
            continue;
        }

        let anchored = pattern.starts_with('/');
        let clean = pattern.trim_start_matches('/');
        if anchored || clean.contains('/') {
            if fnmatch_case(rel_posix, clean)
                || (!clean.is_empty()
                    && rel_posix
                        .strip_prefix(clean)
                        .is_some_and(|rest| rest.starts_with('/')))
            {
                return true;
            }
        } else if parts.iter().any(|part| fnmatch_case(part, clean)) {
            return true;
        }
    }
    false
}

fn path_to_posix(path: &Path) -> String {
    let mut parts = Vec::new();
    let is_abs = path.is_absolute();
    for comp in path.components() {
        match comp {
            Component::Normal(os_str) => parts.push(os_str.to_string_lossy().into_owned()),
            Component::RootDir
            | Component::CurDir
            | Component::ParentDir
            | Component::Prefix(_) => {}
        }
    }
    if is_abs {
        format!("/{}", parts.join("/"))
    } else {
        parts.join("/")
    }
}

fn path_to_module_id(rel_to_source_root: &Path) -> Option<(String, bool)> {
    let parts: Vec<String> = rel_to_source_root
        .components()
        .filter_map(|c| match c {
            Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    let last = parts.last()?;
    if last == "__init__.py" {
        if parts.len() <= 1 {
            return None;
        }
        return Some((parts[..parts.len() - 1].join("."), true));
    }
    let stem = Path::new(last).file_stem()?.to_string_lossy().into_owned();
    let mut mod_parts = parts[..parts.len() - 1].to_vec();
    mod_parts.push(stem);
    Some((mod_parts.join("."), false))
}

struct WalkContext<'a> {
    scan_root: &'a Path,
    skip_dirs: &'a BTreeSet<PathBuf>,
    resolved_root: &'a Path,
    gitignore_patterns: &'a [String],
    exclude_patterns: &'a [String],
    seen_files: &'a mut BTreeSet<String>,
    seen_dirs: BTreeSet<PathBuf>,
    discovered: &'a mut Vec<DiscoveredModule>,
}

#[allow(
    clippy::case_sensitive_file_extension_comparisons,
    reason = "Python source extensions (.py/.pyi) are lowercase by PEP specification"
)]
fn walk_scan_root(current_dir: &Path, ctx: &mut WalkContext<'_>) -> Result<(), PywardError> {
    let canon_current = fs::canonicalize(current_dir)?;
    if !ctx.seen_dirs.insert(canon_current) {
        return Ok(());
    }
    let mut dir_entries = Vec::new();
    let mut file_entries = Vec::new();

    for entry_res in fs::read_dir(current_dir)? {
        let entry = entry_res?;
        let file_type = entry.file_type()?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = entry.path();
        if file_type.is_dir() || (file_type.is_symlink() && path.is_dir()) {
            dir_entries.push((name, path));
        } else if file_type.is_file() || (file_type.is_symlink() && path.is_file()) {
            file_entries.push((name, path));
        }
    }

    dir_entries.sort_by(|a, b| a.0.cmp(&b.0));
    file_entries.sort_by(|a, b| a.0.cmp(&b.0));

    for (fname, raw_file) in file_entries {
        if !fname.ends_with(".py") {
            continue;
        }
        let abs_file = fs::canonicalize(&raw_file)?;
        let rel_workspace = match abs_file.strip_prefix(ctx.resolved_root) {
            Ok(rel) => path_to_posix(rel),
            Err(_) => path_to_posix(&abs_file),
        };

        if ctx.seen_files.contains(&rel_workspace) {
            continue;
        }
        if matches_gitignore(&rel_workspace, false, ctx.gitignore_patterns)
            || matches_exclude_patterns(&rel_workspace, false, ctx.exclude_patterns)
        {
            continue;
        }

        let Ok(rel_to_sr) = abs_file.strip_prefix(ctx.scan_root) else {
            continue;
        };
        let Some((module_id, is_package)) = path_to_module_id(rel_to_sr) else {
            continue;
        };
        ctx.seen_files.insert(rel_workspace.clone());
        ctx.discovered.push(DiscoveredModule {
            module_id,
            file_path: rel_workspace,
            abs_path: abs_file,
            is_package,
        });
    }

    for (dname, raw_dir) in dir_entries {
        if is_excluded_name(&dname) {
            continue;
        }
        let Ok(candidate_dir) = fs::canonicalize(&raw_dir) else {
            continue;
        };
        if ctx.skip_dirs.contains(&candidate_dir) || ctx.seen_dirs.contains(&candidate_dir) {
            continue;
        }
        let rel_dir_posix = match candidate_dir.strip_prefix(ctx.resolved_root) {
            Ok(rel) => path_to_posix(rel),
            Err(_) => dname,
        };
        if matches_gitignore(&rel_dir_posix, true, ctx.gitignore_patterns)
            || matches_exclude_patterns(&rel_dir_posix, true, ctx.exclude_patterns)
        {
            continue;
        }
        walk_scan_root(&candidate_dir, ctx)?;
    }

    Ok(())
}

fn detect_unique_nested_pyproject_root(resolved_root: &Path) -> Option<(PathBuf, PathBuf)> {
    if resolved_root.join("pyproject.toml").is_file() {
        return None;
    }
    let Ok(entries) = fs::read_dir(resolved_root) else {
        return None;
    };
    let mut nested_roots: Vec<PathBuf> = Vec::new();
    for entry_res in entries {
        let Ok(entry) = entry_res else {
            continue;
        };
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        let name = entry.file_name().to_string_lossy().into_owned();
        if is_excluded_name(&name) {
            continue;
        }
        let path = entry.path();
        if (ft.is_dir() || (ft.is_symlink() && path.is_dir()))
            && path.join("pyproject.toml").is_file()
            && let Ok(canon) = fs::canonicalize(&path)
        {
            nested_roots.push(canon);
        }
    }
    if nested_roots.len() != 1 {
        return None;
    }
    let nested = nested_roots.into_iter().next()?;
    let nested_src = nested.join("src");
    let source_root = if nested_src.is_dir() && !nested_src.join("__init__.py").is_file() {
        fs::canonicalize(&nested_src).ok()?
    } else {
        nested.clone()
    };
    Some((source_root, nested))
}

fn resolve_roots_to_scan(
    resolved_root: &Path,
    explicit_source_roots: Option<&[PathBuf]>,
    project_cfg: &ProjectConfig,
) -> Result<Vec<(PathBuf, BTreeSet<PathBuf>)>, PywardError> {
    let configured_srs: Option<&[PathBuf]> = match explicit_source_roots {
        Some(srs) if !srs.is_empty() => Some(srs),
        _ if !project_cfg.source_roots.is_empty() => Some(&project_cfg.source_roots),
        _ => None,
    };

    let mut roots_to_scan: Vec<(PathBuf, BTreeSet<PathBuf>)> = Vec::new();
    if let Some(srs) = configured_srs {
        for sr in srs {
            let candidate = if sr.is_absolute() {
                sr.clone()
            } else {
                resolved_root.join(sr)
            };
            if candidate.is_dir() {
                let canon = fs::canonicalize(candidate)?;
                roots_to_scan.push((canon, BTreeSet::new()));
            }
        }
        return Ok(roots_to_scan);
    }

    let src_dir = resolved_root.join("src");
    if src_dir.is_dir() && !src_dir.join("__init__.py").is_file() {
        let canon_src = fs::canonicalize(&src_dir)?;
        let mut skip = BTreeSet::new();
        skip.insert(canon_src.clone());
        roots_to_scan.push((canon_src, BTreeSet::new()));
        roots_to_scan.push((resolved_root.to_path_buf(), skip));
    } else if !project_cfg.uv_workspace_members.is_empty() {
        let mut skip = BTreeSet::new();
        for member in &project_cfg.uv_workspace_members {
            let member_dir = resolved_root.join(member);
            if member_dir.is_dir()
                && let Ok(canon_member) = fs::canonicalize(&member_dir)
            {
                let member_src = canon_member.join("src");
                if member_src.is_dir() && !member_src.join("__init__.py").is_file() {
                    if let Ok(canon_ms) = fs::canonicalize(&member_src) {
                        roots_to_scan.push((canon_ms, BTreeSet::new()));
                    }
                } else {
                    roots_to_scan.push((canon_member.clone(), BTreeSet::new()));
                }
                skip.insert(canon_member);
            }
        }
        roots_to_scan.push((resolved_root.to_path_buf(), skip));
    } else if let Some((nested_sr, skip_root)) = detect_unique_nested_pyproject_root(resolved_root)
    {
        let mut skip = BTreeSet::new();
        skip.insert(skip_root);
        roots_to_scan.push((nested_sr, BTreeSet::new()));
        roots_to_scan.push((resolved_root.to_path_buf(), skip));
    } else {
        roots_to_scan.push((resolved_root.to_path_buf(), BTreeSet::new()));
    }

    Ok(roots_to_scan)
}

/// Discover all Python files in `root` and map them to dotted module IDs.
pub fn discover_modules(
    root: &Path,
    source_roots: Option<&[PathBuf]>,
) -> Result<Vec<DiscoveredModule>, PywardError> {
    discover_modules_with_excludes(root, source_roots, &[])
}

/// Discover Python files in `root`, applying `[tool.pyward]` config and exclude globs.
pub fn discover_modules_with_excludes(
    root: &Path,
    source_roots: Option<&[PathBuf]>,
    excludes: &[String],
) -> Result<Vec<DiscoveredModule>, PywardError> {
    let resolved_root = fs::canonicalize(root)?;
    let gitignore_patterns = load_gitignore_patterns(&resolved_root);
    let project_cfg = load_project_config(&resolved_root);
    let mut merged_excludes = project_cfg.exclude.clone();
    merged_excludes.extend(excludes.iter().cloned());

    let roots_to_scan = resolve_roots_to_scan(&resolved_root, source_roots, &project_cfg)?;

    let mut seen_files = BTreeSet::new();
    let mut discovered = Vec::new();

    for (scan_root, skip_dirs) in roots_to_scan {
        let mut ctx = WalkContext {
            scan_root: &scan_root,
            skip_dirs: &skip_dirs,
            resolved_root: &resolved_root,
            gitignore_patterns: &gitignore_patterns,
            exclude_patterns: &merged_excludes,
            seen_files: &mut seen_files,
            seen_dirs: BTreeSet::new(),
            discovered: &mut discovered,
        };
        walk_scan_root(&scan_root, &mut ctx)?;
    }

    discovered.sort_by(|a, b| a.file_path.cmp(&b.file_path));
    Ok(discovered)
}

fn find_package_parent_under(
    root: &Path,
    cur: &Path,
    depth: usize,
    pkg_name: &str,
) -> Option<String> {
    if depth > 2 {
        return None;
    }
    let entries = fs::read_dir(cur).ok()?;
    let mut subdirs: Vec<PathBuf> = Vec::new();
    for entry_res in entries {
        let Ok(entry) = entry_res else {
            continue;
        };
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        let name = entry.file_name().to_string_lossy().into_owned();
        if is_excluded_name(&name) {
            continue;
        }
        let path = entry.path();
        if ft.is_dir() || (ft.is_symlink() && path.is_dir()) {
            if depth >= 1
                && name == pkg_name
                && cur != root
                && (path.join("__init__.py").is_file() || has_any_py_file(&path))
                && let Ok(rel_parent) = cur.strip_prefix(root)
            {
                return Some(path_to_posix(rel_parent));
            }
            subdirs.push(path);
        }
    }
    subdirs.sort();
    for sub in subdirs {
        if let Some(found) = find_package_parent_under(root, &sub, depth + 1, pkg_name) {
            return Some(found);
        }
    }
    None
}

#[allow(
    clippy::case_sensitive_file_extension_comparisons,
    reason = "Python source extensions (.py) are lowercase by PEP specification"
)]
fn has_any_py_file(dir: &Path) -> bool {
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    for entry_res in entries {
        let Ok(entry) = entry_res else {
            continue;
        };
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.ends_with(".py") {
            return true;
        }
    }
    false
}

/// Suggest an explicit `--source-root` hint if no internal imports resolved despite nested packages.
pub fn suggest_source_root_hint(root: &Path, workspace: &ResolvedWorkspace) -> Option<String> {
    if workspace.modules.len() < 5
        || workspace.imports.iter().any(|imp| imp.is_internal)
        || workspace.imports.is_empty()
    {
        return None;
    }
    let mut ext_counts: BTreeMap<&str, usize> = BTreeMap::new();
    for imp in &workspace.imports {
        let top = imp.to_module_id.split('.').next().unwrap_or("");
        if !top.is_empty() {
            *ext_counts.entry(top).or_insert(0) += 1;
        }
    }
    let mut ranked: Vec<(&str, usize)> = ext_counts.into_iter().collect();
    ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));

    let canon_root = fs::canonicalize(root).ok()?;
    for (top_pkg, _) in ranked.into_iter().take(5) {
        if let Some(parent_rel) = find_package_parent_under(&canon_root, &canon_root, 0, top_pkg)
            && !parent_rel.is_empty()
        {
            return Some(format!(
                "no internal imports resolved; external import '{top_pkg}' matches '{parent_rel}/{top_pkg}'. \
                 Re-run with `--source-root {parent_rel}` or set `[tool.pyward].source_roots` in pyproject.toml."
            ));
        }
    }
    None
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    reason = "test fixtures unwrap setup and assertions"
)]
mod tests {
    use std::fs;

    use tempfile::TempDir;

    use super::discover_modules;

    #[test]
    fn discovers_src_layout_and_gitignore() {
        let dir = TempDir::new().unwrap();
        let root = dir.path();

        fs::write(root.join(".gitignore"), "ignored_mod.py\nignored_dir/\n").unwrap();
        fs::create_dir_all(root.join("src/pkg")).unwrap();
        fs::write(root.join("src/pkg/__init__.py"), "").unwrap();
        fs::write(root.join("src/pkg/app.py"), "x = 1\n").unwrap();
        fs::write(root.join("src/pkg/ignored_mod.py"), "y = 2\n").unwrap();
        fs::create_dir_all(root.join("src/pkg/ignored_dir")).unwrap();
        fs::write(root.join("src/pkg/ignored_dir/sub.py"), "z = 3\n").unwrap();
        fs::create_dir_all(root.join("tests")).unwrap();
        fs::write(root.join("tests/test_app.py"), "def test_ok(): pass\n").unwrap();

        let modules = discover_modules(root, None).unwrap();
        let ids: Vec<(&str, &str, bool)> = modules
            .iter()
            .map(|m| (m.module_id.as_str(), m.file_path.as_str(), m.is_package))
            .collect();

        assert_eq!(
            ids,
            vec![
                ("pkg", "src/pkg/__init__.py", true),
                ("pkg.app", "src/pkg/app.py", false),
                ("tests.test_app", "tests/test_app.py", false),
            ]
        );
    }

    #[test]
    fn respects_explicit_source_roots() {
        let dir = TempDir::new().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("custom_root/my_pkg")).unwrap();
        fs::write(root.join("custom_root/my_pkg/mod_a.py"), "").unwrap();
        fs::write(root.join("top_script.py"), "").unwrap();

        let srs = vec![std::path::PathBuf::from("custom_root")];
        let modules = discover_modules(root, Some(&srs)).unwrap();
        assert_eq!(modules.len(), 1);
        assert_eq!(modules[0].module_id, "my_pkg.mod_a");
        assert_eq!(modules[0].file_path, "custom_root/my_pkg/mod_a.py");
    }

    #[test]
    fn parses_custom_entrypoint_packs_shorthand_and_tables() {
        let dir = TempDir::new().unwrap();
        let root = dir.path();
        fs::write(
            root.join("pyproject.toml"),
            r#"
[tool.pyward.entrypoint_packs]
ai-tools = ["tool", "function_tool"]
single-dec = "dlt.source"

[tool.pyward.entrypoint_packs.dlt]
decorators = ["dlt.resource", "dlt.transformer"]
modules = ["pipelines.**"]
symbols = ["pipelines.main:run"]
inherits_from = ["dlt:BaseSource"]
"#,
        )
        .unwrap();

        let packs = super::load_custom_entrypoint_packs(root).unwrap();
        assert_eq!(packs.len(), 3);
        assert_eq!(packs["ai-tools"].decorators, vec!["tool", "function_tool"]);
        assert_eq!(packs["single-dec"].decorators, vec!["dlt.source"]);
        assert_eq!(
            packs["dlt"].decorators,
            vec!["dlt.resource", "dlt.transformer"]
        );
        assert_eq!(packs["dlt"].modules, vec!["pipelines.**"]);
        assert_eq!(packs["dlt"].symbols, vec!["pipelines.main:run"]);
        assert_eq!(packs["dlt"].inherits_from, vec!["dlt:BaseSource"]);

        fs::write(
            root.join("pyproject.toml"),
            "[tool.pyward.entrypoint_packs.bad]\nunknown_key = [\"x\"]\n",
        )
        .unwrap();
        assert!(super::load_custom_entrypoint_packs(root).is_err());
    }
}
