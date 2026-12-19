use std::collections::HashMap;

/// Exact-case `fnmatch`-compatible glob matcher (`*`, `?`, `[seq]`, `[!seq]`).
pub fn fnmatch_case(name: &str, pattern: &str) -> bool {
    let n: Vec<char> = name.chars().collect();
    let p: Vec<char> = pattern.chars().collect();
    fnmatch_chars(&n, &p)
}

fn fnmatch_chars(n: &[char], p: &[char]) -> bool {
    if p.is_empty() {
        return n.is_empty();
    }
    match p[0] {
        '*' => {
            let mut rest_p = &p[1..];
            while rest_p.first() == Some(&'*') {
                rest_p = &rest_p[1..];
            }
            if rest_p.is_empty() {
                return true;
            }
            for i in 0..=n.len() {
                if fnmatch_chars(&n[i..], rest_p) {
                    return true;
                }
            }
            false
        }
        '?' => !n.is_empty() && fnmatch_chars(&n[1..], &p[1..]),
        '[' => {
            if n.is_empty() {
                return false;
            }
            if let Some((matched, next_p_idx)) = match_char_class(n[0], &p[1..]) {
                matched && fnmatch_chars(&n[1..], &p[1 + next_p_idx..])
            } else {
                n[0] == '[' && fnmatch_chars(&n[1..], &p[1..])
            }
        }
        c => !n.is_empty() && n[0] == c && fnmatch_chars(&n[1..], &p[1..]),
    }
}

fn match_char_class(ch: char, rest: &[char]) -> Option<(bool, usize)> {
    let mut i = 0;
    let negate = matches!(rest.first(), Some('!' | '^'));
    if negate {
        i += 1;
    }
    if i < rest.len() && rest[i] == ']' {
        i += 1;
    }
    while i < rest.len() && rest[i] != ']' {
        i += 1;
    }
    if i >= rest.len() {
        return None;
    }
    let class_chars = &rest[usize::from(negate)..i];
    let mut found = false;
    let mut j = 0;
    while j < class_chars.len() {
        if j + 2 < class_chars.len() && class_chars[j + 1] == '-' {
            let start = class_chars[j];
            let end = class_chars[j + 2];
            if ch >= start && ch <= end {
                found = true;
            }
            j += 3;
        } else {
            if ch == class_chars[j] {
                found = true;
            }
            j += 1;
        }
    }
    let matched = if negate { !found } else { found };
    Some((matched, i + 1))
}

/// Match a delimited path or module string against a glob pattern (`**` matches 0+ segments).
fn match_delimited(value: &str, pattern: &str, sep: char) -> bool {
    if pattern == "**" {
        return true;
    }
    let val_parts: Vec<&str> = if value.is_empty() {
        Vec::new()
    } else {
        value.split(sep).collect()
    };
    let pat_parts: Vec<&str> = if pattern.is_empty() {
        Vec::new()
    } else {
        pattern.split(sep).collect()
    };

    let mut memo: HashMap<(usize, usize), bool> = HashMap::new();
    dp(&val_parts, &pat_parts, 0, 0, &mut memo)
}

/// Match a dotted Python module ID against a glob pattern (`**` matches 0+ segments).
pub fn match_module(module_id: &str, pattern: &str) -> bool {
    match_delimited(module_id, pattern, '.')
}

/// Match a POSIX relative file/directory path against a glob pattern (`**` matches 0+ segments).
pub fn match_path_glob(rel_path: &str, pattern: &str) -> bool {
    match_delimited(rel_path, pattern, '/')
}

fn dp(
    mod_parts: &[&str],
    pat_parts: &[&str],
    i: usize,
    j: usize,
    memo: &mut HashMap<(usize, usize), bool>,
) -> bool {
    if let Some(&cached) = memo.get(&(i, j)) {
        return cached;
    }
    let res = if j == pat_parts.len() {
        i == mod_parts.len()
    } else if pat_parts[j] == "**" {
        dp(mod_parts, pat_parts, i, j + 1, memo)
            || (i < mod_parts.len() && dp(mod_parts, pat_parts, i + 1, j, memo))
    } else if i < mod_parts.len() && fnmatch_case(mod_parts[i], pat_parts[j]) {
        dp(mod_parts, pat_parts, i + 1, j + 1, memo)
    } else {
        false
    };
    memo.insert((i, j), res);
    res
}

/// Match a canonical symbol ID (`module:QualName` or `module`) against `pattern`.
pub fn match_symbol(symbol_id: &str, pattern: &str) -> bool {
    if let Some((pat_mod, pat_sym)) = pattern.split_once(':') {
        if let Some((sym_mod, sym_name)) = symbol_id.split_once(':') {
            return match_module(sym_mod, pat_mod) && fnmatch_case(sym_name, pat_sym);
        }
        return false;
    }

    if let Some((sym_mod, sym_name)) = symbol_id.split_once(':') {
        if pattern.contains('.') || pattern.contains("**") {
            return match_module(sym_mod, pattern) || fnmatch_case(symbol_id, pattern);
        }
        return fnmatch_case(sym_name, pattern) || match_module(sym_mod, pattern);
    }

    match_module(symbol_id, pattern)
}

/// Return `true` if `value` matches any pattern in `patterns` under `matcher`.
pub fn match_any<F>(value: &str, patterns: &[String], matcher: F) -> bool
where
    F: Fn(&str, &str) -> bool,
{
    patterns.iter().any(|pat| matcher(value, pat))
}

/// Return `true` if a decorator matches any glob or symbol pattern in `patterns`.
pub fn decorator_matches(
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

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    reason = "proptest assertions unwrap valid test inputs"
)]
mod tests {
    use proptest::prelude::*;

    use super::{match_module, match_symbol};

    proptest! {
        #[test]
        fn proptest_match_module_reflexive_and_wildcard(
            segs in prop::collection::vec("[a-z_]{1,6}", 1..5),
        ) {
            let mod_id = segs.join(".");
            prop_assert!(match_module(&mod_id, "**"));
            prop_assert!(match_module(&mod_id, &mod_id));
            let prefix_star = format!("{}.**", segs[0]);
            prop_assert!(match_module(&mod_id, &prefix_star));
        }

        #[test]
        fn proptest_match_symbol_exact_and_colon_wildcard(
            mod_segs in prop::collection::vec("[a-z]{1,5}", 1..4),
            sym_name in "[A-Za-z_]{1,8}",
        ) {
            let mod_id = mod_segs.join(".");
            let sym_id = format!("{mod_id}:{sym_name}");
            let mod_star = format!("{mod_id}:*");
            let sym_star = format!("**:{sym_name}");
            prop_assert!(match_symbol(&sym_id, &sym_id));
            prop_assert!(match_symbol(&sym_id, &mod_star));
            prop_assert!(match_symbol(&sym_id, &sym_star));
        }
    }
}
