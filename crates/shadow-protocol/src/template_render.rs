//! Single-source `SHADOW_` template-variable rendering (REQ-SHADOW-042).
//!
//! The skills, commands and agents faces render their markdown bodies
//! through THIS one function; none of them may keep a private copy (the
//! REQ-SHADOW-042 grouping clause). Data-contract face: the four variable
//! names and the substitution semantics are the shared vocabulary, in the
//! same sense as the redaction word list. Exactly four variables exist:
//!
//! | variable | resolves to |
//! | --- | --- |
//! | `${SHADOW_SKILL_DIR}` | the SKILL.md directory (skill/command faces only) |
//! | `${SHADOW_PROJECT_DIR}` | the project working directory |
//! | `${SHADOW_SESSION_ID}` | the session id (when the host has one) |
//! | `${SHADOW_EFFORT}` | the session effort level (when set) |
//!
//! An absent source (no skill directory, an unset session id or effort)
//! leaves its substitution form VERBATIM — presence renders, absence keeps
//! the operator's text, and an unknown `${...}` form is never touched (the
//! markdown face is prose, not a config). Values substitute literally and
//! are never re-scanned.

use std::path::Path;

/// The render-time variable bundle. Built by each consumer face from its own
/// context; `skill_dir` stays `None` on faces without a skill directory
/// (agents) and those forms then render verbatim.
#[derive(Debug, Clone, Copy)]
pub struct TemplateVariables<'a> {
    /// The SKILL.md directory (the skill / command faces).
    pub skill_dir: Option<&'a Path>,
    /// The project working directory.
    pub project_dir: &'a Path,
    /// The session id, when the host has one.
    pub session_id: Option<&'a str>,
    /// The session effort level, when set.
    pub effort: Option<&'a str>,
}

/// Renders the four `SHADOW_` template variables in `input`. ONE pass: a
/// substituted value is never re-scanned, so a path containing another
/// variable's form cannot compound.
#[must_use]
pub fn render_template_variables(input: &str, variables: &TemplateVariables) -> String {
    let candidates: [(&str, Option<String>); 4] = [
        (
            "${SHADOW_SKILL_DIR}",
            variables
                .skill_dir
                .map(|d| d.to_string_lossy().into_owned()),
        ),
        (
            "${SHADOW_PROJECT_DIR}",
            Some(variables.project_dir.to_string_lossy().into_owned()),
        ),
        (
            "${SHADOW_SESSION_ID}",
            variables.session_id.map(str::to_owned),
        ),
        ("${SHADOW_EFFORT}", variables.effort.map(str::to_owned)),
    ];
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(pos) = rest.find("${SHADOW_") {
        out.push_str(&rest[..pos]);
        let after = &rest[pos..];
        match candidates.iter().find(|(form, _)| after.starts_with(form)) {
            Some((form, Some(value))) => {
                out.push_str(value);
                rest = &after[form.len()..];
            }
            Some((form, None)) => {
                // Absent source: the form rides verbatim (presence renders,
                // absence keeps the operator's text).
                out.push_str(&after[..form.len()]);
                rest = &after[form.len()..];
            }
            None => {
                // Not one of the four: copy two bytes and keep scanning, so
                // `${SHADOW_OTHER}` and friends stay untouched.
                out.push_str("${");
                rest = &after[2..];
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::{Path, TemplateVariables, render_template_variables};

    fn vars<'a>(
        skill_dir: Option<&'a Path>,
        project_dir: &'a Path,
        session_id: Option<&'a str>,
        effort: Option<&'a str>,
    ) -> TemplateVariables<'a> {
        TemplateVariables {
            skill_dir,
            project_dir,
            session_id,
            effort,
        }
    }

    #[test]
    fn test_render_template_variables_all_present() {
        let variables = vars(
            Some(Path::new("/home/u/.shadow/skills/probe")),
            Path::new("/work/repo"),
            Some("sess-1"),
            Some("high"),
        );
        let out = render_template_variables(
            "dir=${SHADOW_SKILL_DIR} proj=${SHADOW_PROJECT_DIR} id=${SHADOW_SESSION_ID} effort=${SHADOW_EFFORT}",
            &variables,
        );
        assert_eq!(
            out,
            "dir=/home/u/.shadow/skills/probe proj=/work/repo id=sess-1 effort=high"
        );
    }

    #[test]
    fn test_render_template_variables_absent_sources_kept_verbatim() {
        let variables = vars(None, Path::new("/w"), None, None);
        let out = render_template_variables(
            "s=${SHADOW_SKILL_DIR} p=${SHADOW_PROJECT_DIR} i=${SHADOW_SESSION_ID} e=${SHADOW_EFFORT}",
            &variables,
        );
        assert_eq!(
            out,
            "s=${SHADOW_SKILL_DIR} p=/w i=${SHADOW_SESSION_ID} e=${SHADOW_EFFORT}"
        );
    }

    #[test]
    fn test_render_template_variables_unknown_forms_untouched() {
        let variables = vars(
            Some(Path::new("/d")),
            Path::new("/w"),
            Some("s"),
            Some("low"),
        );
        let out = render_template_variables(
            "${NOT_A_SHADOW_VAR} ${SHADOW_OTHER} ${lowercase} stay",
            &variables,
        );
        assert_eq!(out, "${NOT_A_SHADOW_VAR} ${SHADOW_OTHER} ${lowercase} stay");
    }

    #[test]
    fn test_render_template_variables_values_not_rescanned() {
        let variables = vars(
            Some(Path::new("/d${SHADOW_PROJECT_DIR}")),
            Path::new("/w"),
            Some("s"),
            Some("low"),
        );
        let out = render_template_variables("x=${SHADOW_SKILL_DIR}", &variables);
        assert_eq!(out, "x=/d${SHADOW_PROJECT_DIR}");
    }
}
