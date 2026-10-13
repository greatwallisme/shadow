//! Single-source `${VAR}` / `${VAR:-default}` expansion (REQ-SHADOW-042).
//!
//! The MCP and LSP configuration faces expand operator-provided strings
//! against the process environment through THIS one function; neither crate
//! may keep a private copy (REQ-SHADOW-042 grouping clause). The syntax is
//! deliberately the shell-style subset CC uses: `${VAR}` resolves against the
//! lookup, `${VAR:-default}` falls back when `VAR` is absent, and a missing
//! variable without a default is LEFT VERBATIM while its name is collected
//! into the caller's missing list — the caller decides whether the list is an
//! error (both config faces collect-and-report) or tolerable.
//!
//! The expansion never reads the process environment itself: the caller owns
//! the lookup, so tests and hosts can inject any env source.

/// Expands every `${VAR}` / `${VAR:-default}` form in `input` against
/// `lookup`.
///
/// Semantics (REQ-SHADOW-042-MCP/LSP):
/// - a resolved variable is replaced by its value, which is NOT re-scanned
///   (no recursive expansion, so a value containing `${...}` stays literal);
/// - `${VAR:-default}` resolves to the value when present, else `default`;
/// - a variable absent from the lookup without a default stays verbatim and
///   its name is pushed onto `missing` once per occurrence site;
/// - `default` may be empty (`${VAR:-}` resolves to the empty string) and
///   must not itself contain `}`.
pub fn expand_env_vars(
    input: &str,
    lookup: &dyn Fn(&str) -> Option<String>,
    missing: &mut Vec<String>,
) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find("${") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end_rel) = after.find('}') else {
            // No closing brace: the rest is literal (a malformed form keeps
            // its bytes; the caller's missing list stays untouched).
            out.push_str(&rest[start..]);
            return out;
        };
        let body = &after[..end_rel];
        rest = &after[end_rel + 1..];
        let (name, default) = match body.split_once(":-") {
            Some((name, default)) => (name, Some(default)),
            None => (body, None),
        };
        if !valid_var_name(name) {
            // Malformed names keep the form verbatim (same discipline as a
            // missing brace) — the config face surfaces them via tests, not
            // silent rewrites.
            out.push_str("${");
            out.push_str(body);
            out.push('}');
            continue;
        }
        match lookup(name) {
            Some(value) => out.push_str(&value),
            None => {
                if let Some(fallback) = default {
                    out.push_str(fallback);
                } else {
                    missing.push(name.to_owned());
                    out.push_str("${");
                    out.push_str(body);
                    out.push('}');
                }
            }
        }
    }
    out.push_str(rest);
    out
}

/// Sorts, dedups and formats the collected missing-variable names into the
/// ONE diagnostic both config faces surface (REQ-SHADOW-042-MCP/LSP — the
/// wording lives here so the MCP and LSP errors cannot drift). `None` when
/// nothing is missing.
#[must_use]
pub fn format_missing_variables(missing: &mut Vec<String>) -> Option<String> {
    if missing.is_empty() {
        return None;
    }
    missing.sort();
    missing.dedup();
    Some(format!(
        "configuration references unset environment variables (no default): {}",
        missing.join(", ")
    ))
}

/// Whether `name` is a valid environment-variable identifier (`[A-Za-z_][A-Za-z0-9_]*`).
fn valid_var_name(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(first) if first.is_ascii_alphabetic() || first == '_' => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::{expand_env_vars, valid_var_name};

    fn env(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect()
    }

    #[test]
    fn test_expand_env_vars_resolves_present_variable() {
        let lookup = env(&[("PROBE_TOKEN", "tok-1")]);
        let mut missing = Vec::new();
        let look = |name: &str| lookup.get(name).cloned();
        let out = expand_env_vars("Bearer ${PROBE_TOKEN}", &look, &mut missing);
        assert_eq!(out, "Bearer tok-1");
        assert!(missing.is_empty());
    }

    #[test]
    fn test_expand_env_vars_default_syntax_falls_back() {
        let lookup = env(&[]);
        let mut missing = Vec::new();
        let look = |name: &str| lookup.get(name).cloned();
        let out = expand_env_vars("${MISSING_VAR:-fallback}", &look, &mut missing);
        assert_eq!(out, "fallback");
        assert!(missing.is_empty(), "a defaulted variable is not missing");
    }

    #[test]
    fn test_expand_env_vars_missing_collected_and_verbatim() {
        let lookup = env(&[]);
        let mut missing = Vec::new();
        let look = |name: &str| lookup.get(name).cloned();
        let out = expand_env_vars("${A_X} and ${B_Y}", &look, &mut missing);
        assert_eq!(out, "${A_X} and ${B_Y}");
        assert_eq!(missing, vec!["A_X", "B_Y"]);
    }

    #[test]
    fn test_expand_env_vars_values_are_not_rescanned() {
        // A resolved value containing `${...}` stays literal: no recursive
        // expansion, so an env value can never smuggle a second lookup.
        let lookup = env(&[("NESTED", "${SHADOW_SKILL_DIR}")]);
        let mut missing = Vec::new();
        let look = |name: &str| lookup.get(name).cloned();
        let out = expand_env_vars("v=${NESTED}", &look, &mut missing);
        assert_eq!(out, "v=${SHADOW_SKILL_DIR}");
        assert!(missing.is_empty());
    }

    #[test]
    fn test_expand_env_vars_malformed_form_kept_verbatim() {
        let lookup = env(&[("OK", "1")]);
        let mut missing = Vec::new();
        let look = |name: &str| lookup.get(name).cloned();
        // Unclosed form and an invalid leading digit both stay verbatim.
        let out = expand_env_vars("a ${UNCLOSED b ${1BAD} c ${OK}", &look, &mut missing);
        assert_eq!(out, "a ${UNCLOSED b ${1BAD} c 1");
        assert!(missing.is_empty());
    }

    #[test]
    fn test_expand_env_vars_empty_default_resolves_empty() {
        let lookup = env(&[]);
        let mut missing = Vec::new();
        let look = |name: &str| lookup.get(name).cloned();
        let out = expand_env_vars("[${VAR:-}]", &look, &mut missing);
        assert_eq!(out, "[]");
        assert!(missing.is_empty());
    }

    #[test]
    fn test_valid_var_name_rejects_bad_leading_chars() {
        assert!(valid_var_name("A_1"));
        assert!(valid_var_name("_ok"));
        assert!(!valid_var_name(""));
        assert!(!valid_var_name("1bad"));
        assert!(!valid_var_name("has-dash"));
        assert!(!valid_var_name("has.dot"));
    }
}
