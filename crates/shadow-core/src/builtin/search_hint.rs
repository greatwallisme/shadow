//! Single-line tool search hints and the Minimal-profile registry
//! (contract 206).
//!
//! Every built-in tool authors a [`SearchHint`] — one hand-written,
//! semantically complete line that replaces the tool's full schema
//! description under the Minimal startup profile. The trait has no default
//! implementation and no derivation fallback: a built-in without an impl
//! cannot enter [`minimal_core_registry`] (the assembly is generic over
//! `Tool + SearchHint`, so the gap is a compile error, not a runtime
//! branch). The full built-in set is pinned by the exhaustive guard test
//! and the contract-205 Full golden, so a newly added tool without a hint
//! goes red in either place.
//!
//! The description swap happens ONLY at this registry-assembly face: the
//! wrapper delegates execution to the inner tool untouched (the execution
//! layer never sees a profile), and the cloned [`ToolDefinition`] keeps
//! every orchestration attribute (concurrency safety, interrupt behavior,
//! outer-timeout argument, operator park, main-agent-only) so the
//! permission pipeline and the orchestrator are unaffected.

use std::sync::Arc;

use futures::future::BoxFuture;

use super::{
    ApplyPatchTool, BashTool, EditTool, GlobTool, GrepTool, LsTool, ReadTool, SshTool, StatTool,
    TaskCreateTool, TaskGetTool, TaskListTool, TaskTool, TaskUpdateTool, WebFetchTool,
    WebSearchTool, WriteTool,
};
use crate::toolkit::ask::AskUserQuestionTool;
use crate::toolkit::{Tool, ToolContext, ToolDefinition, ToolError, ToolOutput, ToolRegistry};

/// The tool's single-line description variant (contract 206): authored per
/// built-in, non-empty, one line — readable on its own without the full
/// prompt text.
pub(crate) trait SearchHint {
    /// The single-line hint.
    fn search_hint(&self) -> &'static str;
}

impl SearchHint for ReadTool {
    fn search_hint(&self) -> &'static str {
        "Read the full contents of a file, optionally by line range; image files return as visual blocks."
    }
}

impl SearchHint for LsTool {
    fn search_hint(&self) -> &'static str {
        "List the entries of a directory."
    }
}

impl SearchHint for GrepTool {
    fn search_hint(&self) -> &'static str {
        "Search a file, or a directory tree recursively, for lines matching a regex pattern."
    }
}

impl SearchHint for GlobTool {
    fn search_hint(&self) -> &'static str {
        "Expand a glob pattern to matching paths (respects .gitignore, skips hidden files)."
    }
}

impl SearchHint for EditTool {
    fn search_hint(&self) -> &'static str {
        // N5 (batch 4c2, third-party review): the Minimal-profile hint kept
        // only the action — the full profile's description carries the
        // read-first precondition ("This tool will fail if you did not read
        // the file first"), and the model meeting it for the first time via
        // a tool error is exactly the discoverability the hint exists to
        // prevent.
        "Replace an exact string occurrence in a file (fails if you did not read the file first)."
    }
}

impl SearchHint for WriteTool {
    fn search_hint(&self) -> &'static str {
        "Write content to a file, overwriting it (read the file first if it exists)."
    }
}

impl SearchHint for ApplyPatchTool {
    fn search_hint(&self) -> &'static str {
        "Apply a line-oriented patch (`-` remove, `+` add) to a file."
    }
}

impl SearchHint for BashTool {
    fn search_hint(&self) -> &'static str {
        "Run a shell command and capture stdout/stderr, with an optional per-call timeout."
    }
}

impl SearchHint for SshTool {
    fn search_hint(&self) -> &'static str {
        "Run a command on, or read or write a file on, the configured remote host."
    }
}

impl SearchHint for StatTool {
    fn search_hint(&self) -> &'static str {
        "Report one path's type, size, modification time, mode and symlink target without reading it."
    }
}

impl SearchHint for TaskTool {
    fn search_hint(&self) -> &'static str {
        "Run a nested subagent turn with a prompt, optionally selecting a named agent."
    }
}

impl SearchHint for TaskCreateTool {
    fn search_hint(&self) -> &'static str {
        "Create a task in the session task list (subject, description, active_form)."
    }
}

impl SearchHint for TaskUpdateTool {
    fn search_hint(&self) -> &'static str {
        "Update a task by id (fields or status incl. deleted)."
    }
}

impl SearchHint for TaskGetTool {
    fn search_hint(&self) -> &'static str {
        "Get one task by id with its full description."
    }
}

impl SearchHint for TaskListTool {
    fn search_hint(&self) -> &'static str {
        "List every task as id/status/subject rows."
    }
}

impl SearchHint for AskUserQuestionTool {
    fn search_hint(&self) -> &'static str {
        "Ask the operator one or more clarifying questions with selectable options."
    }
}

impl SearchHint for super::report_findings::ReportFindingsTool {
    fn search_hint(&self) -> &'static str {
        "Report verified code-review findings as a typed list for the host UI to render."
    }
}

impl SearchHint for super::TaskStopTool {
    fn search_hint(&self) -> &'static str {
        "Stop one running delegation by id without ending this turn; omit the id to list running ids."
    }
}

impl SearchHint for WebSearchTool {
    fn search_hint(&self) -> &'static str {
        "Search the web to discover unknown information sources; returns title/link/snippet rows."
    }
}

impl SearchHint for WebFetchTool {
    fn search_hint(&self) -> &'static str {
        "Fetch and read the main text content of a known web page URL (http/https)."
    }
}

/// A built-in tool presenting its [`SearchHint`] as the schema description
/// (contract 206). Execution delegates to the inner tool unchanged; only
/// the definition face (what the model sees in the tool table) is swapped,
/// at assembly time.
#[derive(Debug)]
pub(crate) struct SearchHintTool {
    inner: Arc<dyn Tool>,
    definition: ToolDefinition,
}

impl SearchHintTool {
    /// Wraps `tool`, replacing its schema description with `hint`.
    fn new(tool: Arc<dyn Tool>, hint: &'static str) -> Self {
        let mut definition = tool.definition().clone();
        hint.clone_into(&mut definition.description);
        Self {
            inner: tool,
            definition,
        }
    }
}

impl Tool for SearchHintTool {
    fn definition(&self) -> &ToolDefinition {
        &self.definition
    }

    fn run<'a>(
        &'a self,
        ctx: &'a ToolContext,
        args: serde_json::Value,
    ) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
        self.inner.run(ctx, args)
    }
}

/// Wraps a built-in tool with its search hint. The `SearchHint` bound is
/// the compile-time exhaustiveness gate: a tool without an authored hint
/// cannot be registered into the Minimal registry.
fn hinted<T: Tool + SearchHint + 'static>(tool: T) -> Arc<dyn Tool> {
    let hint = tool.search_hint();
    Arc::new(SearchHintTool::new(Arc::new(tool), hint))
}

/// The Minimal-profile registry (contract 206): exactly the six core tools,
/// each presenting its single-line hint. Insertion order follows the
/// contract's enumeration (bash, read, edit, write, glob, grep). Extension
/// sources (web / MCP / LSP / Lua) register through their own wiring faces
/// and are not part of this builder.
#[must_use]
pub fn minimal_core_registry() -> ToolRegistry {
    let registry = ToolRegistry::new();
    registry.register(hinted(BashTool));
    registry.register(hinted(ReadTool));
    registry.register(hinted(EditTool));
    registry.register(hinted(WriteTool));
    registry.register(hinted(GlobTool));
    registry.register(hinted(GrepTool));
    registry
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every built-in tool with its authored hint, in `builtin_registry`
    /// insertion order (ten core tools, the four task tools from 174,
    /// contract 189's ask tool, the code-review reporting tool, the
    /// per-delegation stop tool appended 2026-10-20, and the read-only
    /// `stat` tool appended 2026-10-28 — eighteen total; the former "fixed
    /// eleven" comment predated the task-tool family). The name list doubles
    /// as the registry-shape guard: a tool added to `builtin_registry`
    /// without a line here goes red on the name-set assert below.
    fn builtin_hint_pairs() -> Vec<(&'static str, &'static str)> {
        vec![
            ("read", ReadTool.search_hint()),
            ("ls", LsTool.search_hint()),
            ("grep", GrepTool.search_hint()),
            ("glob", GlobTool.search_hint()),
            ("edit", EditTool.search_hint()),
            ("write", WriteTool.search_hint()),
            ("apply_patch", ApplyPatchTool.search_hint()),
            ("bash", BashTool.search_hint()),
            ("ssh", SshTool.search_hint()),
            ("task", TaskTool.search_hint()),
            ("TaskCreate", TaskCreateTool.search_hint()),
            ("TaskUpdate", TaskUpdateTool.search_hint()),
            ("TaskGet", TaskGetTool.search_hint()),
            ("TaskList", TaskListTool.search_hint()),
            ("AskUserQuestion", AskUserQuestionTool.search_hint()),
            (
                "report_findings",
                crate::builtin::report_findings::ReportFindingsTool.search_hint(),
            ),
            ("TaskStop", crate::builtin::TaskStopTool.search_hint()),
            ("stat", StatTool.search_hint()),
        ]
    }

    #[test]
    fn test_all_builtin_tools_have_single_line_search_hint() {
        // Contract 206: exhaustive over the FULL built-in registry — every
        // hint non-empty and one line, and the enumerated name list exactly
        // the registry's names in insertion order (no fallback branch, no
        // derivation: each line is hand-authored above).
        let pairs = builtin_hint_pairs();
        let registry = super::super::builtin_registry();
        assert_eq!(
            registry.names(),
            pairs
                .iter()
                .map(|(name, _)| (*name).to_owned())
                .collect::<Vec<_>>(),
            "the enumerated built-ins are exactly the registry, in order"
        );
        for (name, hint) in pairs {
            assert!(!hint.is_empty(), "{name}: hint is empty");
            assert!(!hint.contains('\n'), "{name}: hint spans lines");
        }
    }

    #[test]
    fn test_minimal_edit_hint_carries_read_first_precondition() {
        // Batch 4c2 (third-party review N5): the Minimal hint dropped the
        // read-first precondition the full profile's description carries —
        // the model met it first via a tool error. The hint is the
        // Minimal schema description, so the precondition rides it.
        let hint = super::EditTool.search_hint();
        assert!(
            hint.contains("did not read the file first"),
            "the read-first precondition rides the hint: {hint}"
        );
    }

    #[test]
    fn test_minimal_tool_schema_uses_search_hint() {
        // Contract 206: under Minimal the schema description IS the hint —
        // equal to the tool's authored line and shorter than the full
        // description the Full profile serves.
        let registry = minimal_core_registry();
        let wrapped = registry.get("bash").expect("bash registered");
        assert_eq!(
            wrapped.definition().description,
            BashTool.search_hint(),
            "the schema description is the authored hint"
        );
        assert!(
            wrapped.definition().description.len() < BashTool.definition().description.len(),
            "the hint is shorter than the full prompt"
        );
        // Orchestration attributes survive the swap (the orchestrator reads
        // them off the definition, not the tool name).
        assert_eq!(
            wrapped.definition().outer_timeout_arg,
            BashTool.definition().outer_timeout_arg,
            "the outer-timeout argument survives the description swap"
        );
        assert_eq!(
            wrapped.definition().is_concurrency_safe,
            BashTool.definition().is_concurrency_safe,
            "concurrency safety survives the description swap"
        );
    }

    #[test]
    fn test_minimal_tool_registry_narrows_to_six_core() {
        // Contract 206: exactly the six core tools, nothing else — every
        // non-core built-in (task, ls, apply_patch, ssh, the session list
        // tool, the question surface) and both web tools are absent.
        let names = minimal_core_registry().names();
        assert_eq!(
            names,
            ["bash", "read", "edit", "write", "glob", "grep"],
            "the Minimal registry is exactly the six core tools, in contract order"
        );
        for excluded in [
            "task",
            "ls",
            "apply_patch",
            "ssh",
            "TaskCreate",
            "web_search",
            "web_fetch",
            "AskUserQuestion",
        ] {
            assert!(
                !names.iter().any(|name| name == excluded),
                "{excluded} is not part of the Minimal registry"
            );
        }
    }
}
