use std::collections::BTreeSet;
use std::fs;
use std::path::{Component, Path, PathBuf};

use crate::error::PywardError;
use crate::globmatch::fnmatch_case;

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

fn is_excluded_name(name: &str) -> bool {
    DEFAULT_EXCLUDED_DIRS.contains(&name) || name.ends_with(".egg-info")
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
        if matches_gitignore(&rel_workspace, false, ctx.gitignore_patterns) {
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
        if matches_gitignore(&rel_dir_posix, true, ctx.gitignore_patterns) {
            continue;
        }
        walk_scan_root(&candidate_dir, ctx)?;
    }

    Ok(())
}

/// Discover all Python files in `root` and map them to dotted module IDs.
pub fn discover_modules(
    root: &Path,
    source_roots: Option<&[PathBuf]>,
) -> Result<Vec<DiscoveredModule>, PywardError> {
    let resolved_root = fs::canonicalize(root)?;
    let gitignore_patterns = load_gitignore_patterns(&resolved_root);

    let mut roots_to_scan: Vec<(PathBuf, BTreeSet<PathBuf>)> = Vec::new();
    if let Some(srs) = source_roots
        && !srs.is_empty()
    {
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
    } else {
        let src_dir = resolved_root.join("src");
        if src_dir.is_dir() && !src_dir.join("__init__.py").is_file() {
            let canon_src = fs::canonicalize(&src_dir)?;
            let mut skip = BTreeSet::new();
            skip.insert(canon_src.clone());
            roots_to_scan.push((canon_src, BTreeSet::new()));
            roots_to_scan.push((resolved_root.clone(), skip));
        } else {
            roots_to_scan.push((resolved_root.clone(), BTreeSet::new()));
        }
    }

    let mut seen_files = BTreeSet::new();
    let mut discovered = Vec::new();

    for (scan_root, skip_dirs) in roots_to_scan {
        let mut ctx = WalkContext {
            scan_root: &scan_root,
            skip_dirs: &skip_dirs,
            resolved_root: &resolved_root,
            gitignore_patterns: &gitignore_patterns,
            seen_files: &mut seen_files,
            seen_dirs: BTreeSet::new(),
            discovered: &mut discovered,
        };
        walk_scan_root(&scan_root, &mut ctx)?;
    }

    discovered.sort_by(|a, b| a.file_path.cmp(&b.file_path));
    Ok(discovered)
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
}
