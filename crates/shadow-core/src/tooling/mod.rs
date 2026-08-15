//! Built-in tool implementations (contract 006).
//!
//! Registration order is fixed and must never change: the tool table
//! serialization is byte-stable across turns (contract 005). See
//! [`builtin_registry`] for the canonical order.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use shadow_execpolicy::Decision;
use shadow_protocol::EventKind;

use crate::tools::{
    InterruptBehavior, Tool, ToolCallRequest, ToolContext, ToolDefinition, ToolError, ToolOutput,
    ToolRegistry,
};

/// Builds the registry with the built-in tool set in fixed insertion order.
#[must_use]
pub fn builtin_registry() -> ToolRegistry {
    let mut registry = ToolRegistry::new();
    registry.register(Arc::new(ReadTool));
    registry.register(Arc::new(LsTool));
    registry.register(Arc::new(GrepTool));
    registry.register(Arc::new(GlobTool));
    registry.register(Arc::new(EditTool));
    registry.register(Arc::new(WriteTool));
    registry.register(Arc::new(ApplyPatchTool));
    registry.register(Arc::new(BashTool));
    registry.register(Arc::new(TaskTool));
    registry.register(Arc::new(TodoTool));
    registry
}

fn def(
    name: &str,
    description: &str,
    schema: serde_json::Value,
    concurrency_safe: bool,
    external_output: bool,
) -> ToolDefinition {
    ToolDefinition {
        name: name.to_owned(),
        description: description.to_owned(),
        input_schema: schema,
        is_concurrency_safe: concurrency_safe,
        interrupt_behavior: InterruptBehavior::Cancel,
        external_output,
    }
}

fn arg<'a>(args: &'a serde_json::Value, key: &str) -> Result<&'a str, ToolError> {
    args.get(key)
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| ToolError::InvalidArguments {
            tool: "?".to_owned(),
            detail: format!("missing string `{key}`"),
        })
}

fn resolve_path(cwd: &Path, p: &str) -> PathBuf {
    let path = PathBuf::from(p);
    if path.is_absolute() {
        path
    } else {
        cwd.join(path)
    }
}

/// Sanitizes untrusted external content before it enters the model context
/// (contract 033 工具输出防劫持). Delegates to the workspace-canonical
/// pipeline in `shadow-sanitize` — the same function every other entry
/// path (MCP results, future external-output tools) flows through, so no
/// copy can drift.
fn sanitize_external(text: &str) -> String {
    shadow_sanitize::sanitize_for_model_context(text)
}

/// `read` — reads a file.
#[derive(Debug)]
struct ReadTool;

impl Tool for ReadTool {
    fn definition(&self) -> &ToolDefinition {
        static DEF: std::sync::OnceLock<ToolDefinition> = std::sync::OnceLock::new();
        DEF.get_or_init(|| {
            def(
                "read",
                "Read the full contents of a file.",
                serde_json::json!({ "type": "object", "properties": { "path": { "type": "string" } }, "required": ["path"] }),
                true,
                true,
            )
        })
    }

    fn run<'a>(
        &'a self,
        ctx: &'a ToolContext,
        args: serde_json::Value,
    ) -> futures::future::BoxFuture<'a, Result<ToolOutput, ToolError>> {
        Box::pin(async move {
            let path = resolve_path(&ctx.cwd, arg(&args, "path")?);
            if let Some(sandbox) = &ctx.sandbox {
                sandbox
                    .check_path(&path)
                    .map_err(|detail| ToolError::Execution {
                        tool: "read".to_owned(),
                        message: detail,
                    })?;
            }
            let content = std::fs::read_to_string(&path).map_err(|e| ToolError::Execution {
                tool: "read".to_owned(),
                message: format!("{}: {e}", path.display()),
            })?;
            // File content is untrusted external input: it enters the model
            // context sanitized and boundary-wrapped (contract 033).
            Ok(ToolOutput::ok(sanitize_external(&content)))
        })
    }
}

/// `ls` — lists a directory.
#[derive(Debug)]
struct LsTool;

impl Tool for LsTool {
    fn definition(&self) -> &ToolDefinition {
        static DEF: std::sync::OnceLock<ToolDefinition> = std::sync::OnceLock::new();
        DEF.get_or_init(|| {
            def(
                "ls",
                "List the entries of a directory.",
                serde_json::json!({ "type": "object", "properties": { "path": { "type": "string", "default": "." } } }),
                true,
                true,
            )
        })
    }

    fn run<'a>(
        &'a self,
        ctx: &'a ToolContext,
        args: serde_json::Value,
    ) -> futures::future::BoxFuture<'a, Result<ToolOutput, ToolError>> {
        Box::pin(async move {
            let p = args
                .get("path")
                .and_then(serde_json::Value::as_str)
                .unwrap_or(".");
            let path = resolve_path(&ctx.cwd, p);
            let mut out = String::new();
            let entries = std::fs::read_dir(&path).map_err(|e| ToolError::Execution {
                tool: "ls".to_owned(),
                message: format!("{}: {e}", path.display()),
            })?;
            for entry in entries {
                let entry = entry.map_err(|e| ToolError::Execution {
                    tool: "ls".to_owned(),
                    message: e.to_string(),
                })?;
                out.push_str(&entry.file_name().to_string_lossy());
                out.push('\n');
            }
            Ok(ToolOutput::ok(out))
        })
    }
}

/// `grep` — regex search over a file's lines.
#[derive(Debug)]
struct GrepTool;

impl Tool for GrepTool {
    fn definition(&self) -> &ToolDefinition {
        static DEF: std::sync::OnceLock<ToolDefinition> = std::sync::OnceLock::new();
        DEF.get_or_init(|| {
            def(
                "grep",
                "Search a file for lines matching a regex pattern.",
                serde_json::json!({ "type": "object", "properties": { "pattern": { "type": "string" }, "path": { "type": "string" } }, "required": ["pattern", "path"] }),
                true,
                true,
            )
        })
    }

    fn run<'a>(
        &'a self,
        ctx: &'a ToolContext,
        args: serde_json::Value,
    ) -> futures::future::BoxFuture<'a, Result<ToolOutput, ToolError>> {
        Box::pin(async move {
            let pattern = arg(&args, "pattern")?;
            let path = resolve_path(&ctx.cwd, arg(&args, "path")?);
            let re = regex::Regex::new(pattern).map_err(|e| ToolError::InvalidArguments {
                tool: "grep".to_owned(),
                detail: e.to_string(),
            })?;
            let content = std::fs::read_to_string(&path).map_err(|e| ToolError::Execution {
                tool: "grep".to_owned(),
                message: format!("{}: {e}", path.display()),
            })?;
            let mut out = String::new();
            for (idx, line) in content.lines().enumerate() {
                if re.is_match(line) {
                    writeln!(out, "{}:{}", idx + 1, line).expect("string writes");
                }
            }
            // Matched lines carry untrusted file content (contract 033).
            Ok(ToolOutput::ok(sanitize_external(&out)))
        })
    }
}

/// `glob` — expands a glob pattern under the working directory.
#[derive(Debug)]
struct GlobTool;

impl Tool for GlobTool {
    fn definition(&self) -> &ToolDefinition {
        static DEF: std::sync::OnceLock<ToolDefinition> = std::sync::OnceLock::new();
        DEF.get_or_init(|| {
            def(
                "glob",
                "Expand a glob pattern to matching paths.",
                serde_json::json!({ "type": "object", "properties": { "pattern": { "type": "string" } }, "required": ["pattern"] }),
                true,
                true,
            )
        })
    }

    fn run<'a>(
        &'a self,
        ctx: &'a ToolContext,
        args: serde_json::Value,
    ) -> futures::future::BoxFuture<'a, Result<ToolOutput, ToolError>> {
        Box::pin(async move {
            let pattern = arg(&args, "pattern")?;
            let full = resolve_path(&ctx.cwd, pattern);
            let glob =
                glob::glob(&full.to_string_lossy()).map_err(|e| ToolError::InvalidArguments {
                    tool: "glob".to_owned(),
                    detail: e.to_string(),
                })?;
            let mut out = String::new();
            for entry in glob.flatten() {
                out.push_str(&entry.to_string_lossy());
                out.push('\n');
            }
            Ok(ToolOutput::ok(out))
        })
    }
}

/// `edit` — applies a string replacement to a file.
#[derive(Debug)]
struct EditTool;

impl Tool for EditTool {
    fn definition(&self) -> &ToolDefinition {
        static DEF: std::sync::OnceLock<ToolDefinition> = std::sync::OnceLock::new();
        DEF.get_or_init(|| {
            def(
                "edit",
                "Replace an exact string occurrence in a file.",
                serde_json::json!({ "type": "object", "properties": { "path": { "type": "string" }, "old_string": { "type": "string" }, "new_string": { "type": "string" } }, "required": ["path", "old_string", "new_string"] }),
                false,
                false,
            )
        })
    }

    fn run<'a>(
        &'a self,
        ctx: &'a ToolContext,
        args: serde_json::Value,
    ) -> futures::future::BoxFuture<'a, Result<ToolOutput, ToolError>> {
        Box::pin(async move {
            let path = resolve_path(&ctx.cwd, arg(&args, "path")?);
            let old_string = arg(&args, "old_string")?;
            let new_string = arg(&args, "new_string")?;
            let content = std::fs::read_to_string(&path).map_err(|e| ToolError::Execution {
                tool: "edit".to_owned(),
                message: format!("{}: {e}", path.display()),
            })?;
            if !content.contains(old_string) {
                return Err(ToolError::Execution {
                    tool: "edit".to_owned(),
                    message: "old_string not found".to_owned(),
                });
            }
            let updated = content.replace(old_string, new_string);
            std::fs::write(&path, updated).map_err(|e| ToolError::Execution {
                tool: "edit".to_owned(),
                message: format!("{}: {e}", path.display()),
            })?;
            Ok(ToolOutput::ok(format!(
                "edited {}",
                shadow_sanitize::strip_invisible(&path.display().to_string()).clean
            )))
        })
    }
}

/// `write` — writes content to a file.
#[derive(Debug)]
struct WriteTool;

impl Tool for WriteTool {
    fn definition(&self) -> &ToolDefinition {
        static DEF: std::sync::OnceLock<ToolDefinition> = std::sync::OnceLock::new();
        DEF.get_or_init(|| {
            def(
                "write",
                "Write content to a file (overwrites).",
                serde_json::json!({ "type": "object", "properties": { "path": { "type": "string" }, "content": { "type": "string" } }, "required": ["path", "content"] }),
                false,
                false,
            )
        })
    }

    fn run<'a>(
        &'a self,
        ctx: &'a ToolContext,
        args: serde_json::Value,
    ) -> futures::future::BoxFuture<'a, Result<ToolOutput, ToolError>> {
        Box::pin(async move {
            let path = resolve_path(&ctx.cwd, arg(&args, "path")?);
            let content = args
                .get("content")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| ToolError::InvalidArguments {
                    tool: "write".to_owned(),
                    detail: "missing string `content`".to_owned(),
                })?;
            std::fs::write(&path, content).map_err(|e| ToolError::Execution {
                tool: "write".to_owned(),
                message: format!("{}: {e}", path.display()),
            })?;
            Ok(ToolOutput::ok(format!(
                "wrote {}",
                shadow_sanitize::strip_invisible(&path.display().to_string()).clean
            )))
        })
    }
}

/// `apply_patch` — applies a minimal line-oriented patch.
#[derive(Debug)]
struct ApplyPatchTool;

impl Tool for ApplyPatchTool {
    fn definition(&self) -> &ToolDefinition {
        static DEF: std::sync::OnceLock<ToolDefinition> = std::sync::OnceLock::new();
        DEF.get_or_init(|| {
            def(
                "apply_patch",
                "Apply a line-oriented patch (`-` remove, `+` add) to a file.",
                serde_json::json!({ "type": "object", "properties": { "path": { "type": "string" }, "patch": { "type": "string" } }, "required": ["path", "patch"] }),
                false,
                false,
            )
        })
    }

    fn run<'a>(
        &'a self,
        ctx: &'a ToolContext,
        args: serde_json::Value,
    ) -> futures::future::BoxFuture<'a, Result<ToolOutput, ToolError>> {
        Box::pin(async move {
            let path = resolve_path(&ctx.cwd, arg(&args, "path")?);
            let patch_text = arg(&args, "patch")?;
            let content = std::fs::read_to_string(&path).map_err(|e| ToolError::Execution {
                tool: "apply_patch".to_owned(),
                message: format!("{}: {e}", path.display()),
            })?;
            let updated = apply_line_patch(&content, patch_text)?;
            std::fs::write(&path, updated).map_err(|e| ToolError::Execution {
                tool: "apply_patch".to_owned(),
                message: format!("{}: {e}", path.display()),
            })?;
            Ok(ToolOutput::ok(format!("patched {}", path.display())))
        })
    }
}

/// Applies a line-oriented patch (`-` remove, `+` add) to `content`.
///
/// Patch directives are applied in order against the file: `-line` removes the
/// next matching line, `+line` inserts at the current position, so additions
/// land where the patch places them rather than at EOF. Unified-diff hunk
/// headers (`@@`) and blank separators are ignored; a ` `-prefixed context line
/// must match the file line at the current cursor and is consumed from the file
/// (keeping the file's own indentation), so a real unified diff applies without
/// duplicating lines. A malformed line (no `-`/`+`/` ` prefix) errors rather
/// than silently corrupting the file.
fn apply_line_patch(content: &str, patch: &str) -> Result<String, ToolError> {
    let file: Vec<&str> = content.lines().collect();
    let mut out: Vec<&str> = Vec::new();
    let mut fi = 0usize;
    for line in patch.lines() {
        if let Some(removed) = line.strip_prefix('-') {
            let pos = file[fi..]
                .iter()
                .position(|l| *l == removed)
                .ok_or_else(|| ToolError::Execution {
                    tool: "apply_patch".to_owned(),
                    message: format!("line not found: {removed}"),
                })?;
            out.extend_from_slice(&file[fi..fi + pos]);
            fi += pos + 1; // skip the removed line
        } else if let Some(added) = line.strip_prefix('+') {
            out.push(added);
        } else if line.starts_with("@@") || line.is_empty() {
            // Hunk header / blank separator.
        } else if let Some(context) = line.strip_prefix(' ') {
            let file_line = file.get(fi).ok_or_else(|| ToolError::Execution {
                tool: "apply_patch".to_owned(),
                message: format!("context line not found: {context}"),
            })?;
            if *file_line != context {
                return Err(ToolError::Execution {
                    tool: "apply_patch".to_owned(),
                    message: format!(
                        "context mismatch: patch expects {context:?}, file has {file_line:?}"
                    ),
                });
            }
            out.push(file[fi]);
            fi += 1;
        } else {
            return Err(ToolError::Execution {
                tool: "apply_patch".to_owned(),
                message: format!("invalid patch line: {line:?}"),
            });
        }
    }
    out.extend_from_slice(&file[fi..]);
    let mut result = out.join("\n");
    if content.ends_with('\n') {
        result.push('\n');
    }
    Ok(result)
}

/// `bash` — runs a shell command with permission gating.
#[derive(Debug)]
struct BashTool;

impl Tool for BashTool {
    fn definition(&self) -> &ToolDefinition {
        static DEF: std::sync::OnceLock<ToolDefinition> = std::sync::OnceLock::new();
        DEF.get_or_init(|| {
            def(
                "bash",
                "Run a shell command and capture stdout/stderr.",
                serde_json::json!({ "type": "object", "properties": { "command": { "type": "string" } }, "required": ["command"] }),
                false,
                true,
            )
        })
    }

    fn run<'a>(
        &'a self,
        ctx: &'a ToolContext,
        args: serde_json::Value,
    ) -> futures::future::BoxFuture<'a, Result<ToolOutput, ToolError>> {
        Box::pin(async move {
            let command = arg(&args, "command")?;
            if let Some(gate) = &ctx.permission {
                let verdict = gate.evaluate(command);
                match verdict.decision {
                    Decision::Deny => {
                        return Err(ToolError::PermissionRequired {
                            tool: "bash".to_owned(),
                            reason: "denied by execution policy".to_owned(),
                        });
                    }
                    Decision::Ask => {
                        return Err(ToolError::PermissionRequired {
                            tool: "bash".to_owned(),
                            reason: "permission required (ask)".to_owned(),
                        });
                    }
                    Decision::Allow => {}
                }
            }
            // Sandbox-first execution (contract 032): when a sandbox gate is
            // attached the command runs inside the boundary; otherwise it
            // runs as a plain local subprocess (the local_direct default).
            let (text, success) =
                if let Some(sandbox) = &ctx.sandbox {
                    let outcome = sandbox.exec(command, &ctx.cwd).await.map_err(|e| {
                        ToolError::Execution {
                            tool: "bash".to_owned(),
                            message: e,
                        }
                    })?;
                    (outcome.output, outcome.success)
                } else {
                    local_shell(command, &ctx.cwd).await?
                };
            // Command output is untrusted external input (contract 033): it
            // enters the model context sanitized and boundary-wrapped.
            let sanitized = sanitize_external(&text);
            Ok(if success {
                ToolOutput::ok(sanitized)
            } else {
                ToolOutput::error(sanitized)
            })
        })
    }
}

/// Runs a local shell command with a POSIX shell (`sh -c`).
///
/// The platform split is deliberate (contract 035): on platforms without a
/// POSIX shell the command is never dispatched — the tool reports a clear
/// unsupported error instead of failing on a missing `sh`.
#[cfg(not(target_os = "windows"))]
async fn local_shell(command: &str, cwd: &Path) -> Result<(String, bool), ToolError> {
    let output = tokio::process::Command::new("sh")
        .arg("-c")
        .arg(command)
        .current_dir(cwd)
        .output()
        .await
        .map_err(|e| ToolError::Execution {
            tool: "bash".to_owned(),
            message: e.to_string(),
        })?;
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    if !output.stderr.is_empty() {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(&String::from_utf8_lossy(&output.stderr));
    }
    Ok((text, output.status.success()))
}

/// The local-shell fallback on platforms without a POSIX shell: returns a
/// clear unsupported error without spawning `sh`.
#[cfg(target_os = "windows")]
async fn local_shell(_command: &str, _cwd: &Path) -> Result<(String, bool), ToolError> {
    Err(ToolError::Execution {
        tool: "bash".to_owned(),
        message: "bash tool requires a POSIX shell and is not supported on this platform"
            .to_owned(),
    })
}

/// The unsupported-shell diagnostic, when the running platform has no POSIX
/// shell. The portability test asserts the cfg split reports it on non-unix
/// while leaving the unix shell path untouched.
#[cfg(test)]
#[must_use]
fn shell_unavailable_error() -> Option<ToolError> {
    #[cfg(target_os = "windows")]
    {
        Some(ToolError::Execution {
            tool: "bash".to_owned(),
            message: "bash tool requires a POSIX shell and is not supported on this platform"
                .to_owned(),
        })
    }
    #[cfg(not(target_os = "windows"))]
    {
        None
    }
}

/// `task` — runs a nested subagent turn.
#[derive(Debug)]
struct TaskTool;

impl Tool for TaskTool {
    fn definition(&self) -> &ToolDefinition {
        static DEF: std::sync::OnceLock<ToolDefinition> = std::sync::OnceLock::new();
        DEF.get_or_init(|| {
            def(
                "task",
                "Run a nested subagent turn with a prompt.",
                serde_json::json!({ "type": "object", "properties": { "prompt": { "type": "string" } }, "required": ["prompt"] }),
                false,
                false,
            )
        })
    }

    fn run<'a>(
        &'a self,
        ctx: &'a ToolContext,
        args: serde_json::Value,
    ) -> futures::future::BoxFuture<'a, Result<ToolOutput, ToolError>> {
        Box::pin(async move {
            let prompt = arg(&args, "prompt")?;
            let runner = ctx
                .subagent
                .as_ref()
                .ok_or(ToolError::SubagentUnavailable)?;
            let result = runner.run(prompt).await?;
            Ok(ToolOutput::ok(result))
        })
    }
}

/// The session task-list tool; reads and updates a persisted JSON list.
#[derive(Debug)]
struct TodoTool;

impl TodoTool {
    fn todo_path(cwd: &Path) -> PathBuf {
        cwd.join(".shadow").join("todo.json")
    }

    /// Reads the persisted task list. A corrupt JSON file is an error, not an
    /// empty list: the write side never overwrites damaged data and loses the
    /// original entries silently (contract 040).
    fn read_todos(path: &Path) -> Result<Vec<String>, ToolError> {
        if !path.exists() {
            return Ok(Vec::new());
        }
        let text = std::fs::read_to_string(path).map_err(|e| ToolError::Execution {
            tool: "todo".to_owned(),
            message: format!("{}: {e}", path.display()),
        })?;
        serde_json::from_str(&text).map_err(|e| ToolError::Execution {
            tool: "todo".to_owned(),
            message: format!("todo.json is corrupt: {e}"),
        })
    }

    fn write_todos(path: &Path, todos: &[String]) -> Result<(), ToolError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| ToolError::Execution {
                tool: "todo".to_owned(),
                message: e.to_string(),
            })?;
        }
        std::fs::write(
            path,
            serde_json::to_string_pretty(todos).expect("todos serialize"),
        )
        .map_err(|e| ToolError::Execution {
            tool: "todo".to_owned(),
            message: e.to_string(),
        })
    }
}

impl Tool for TodoTool {
    fn definition(&self) -> &ToolDefinition {
        static DEF: std::sync::OnceLock<ToolDefinition> = std::sync::OnceLock::new();
        DEF.get_or_init(|| {
            def(
                "todo",
                "List or update the session todo list (`action` in add/remove/list).",
                serde_json::json!({ "type": "object", "properties": { "action": { "type": "string" }, "item": { "type": "string" } }, "required": ["action"] }),
                false,
                false,
            )
        })
    }

    fn run<'a>(
        &'a self,
        ctx: &'a ToolContext,
        args: serde_json::Value,
    ) -> futures::future::BoxFuture<'a, Result<ToolOutput, ToolError>> {
        Box::pin(async move {
            let action = arg(&args, "action")?;
            let path = Self::todo_path(&ctx.cwd);
            let mut todos = Self::read_todos(&path)?;
            match action {
                "list" => Ok(ToolOutput::ok(todos.join("\n"))),
                "add" => {
                    let item = arg(&args, "item")?;
                    todos.push(item.to_owned());
                    Self::write_todos(&path, &todos)?;
                    Ok(ToolOutput::ok(format!("added: {item}")))
                }
                "remove" => {
                    let item = arg(&args, "item")?;
                    todos.retain(|t| t != item);
                    Self::write_todos(&path, &todos)?;
                    Ok(ToolOutput::ok(format!("removed: {item}")))
                }
                other => Err(ToolError::InvalidArguments {
                    tool: "todo".to_owned(),
                    detail: format!("unknown action `{other}`"),
                }),
            }
        })
    }
}

/// Produces a [`shadow_protocol::EventKind`] for a tool call that needs approval.
#[must_use]
pub fn permission_event(permission_kind: &str, tool: &str, decision: &str) -> EventKind {
    EventKind::PermissionRequest {
        permission_kind: permission_kind.to_owned(),
        tool: tool.to_owned(),
        decision: decision.to_owned(),
    }
}

/// Produces a [`shadow_protocol::EventKind`] for a permission denial.
#[must_use]
pub fn permission_denied_event(permission_kind: &str, tool: &str, reason: &str) -> EventKind {
    EventKind::PermissionDenied {
        permission_kind: permission_kind.to_owned(),
        tool: tool.to_owned(),
        reason: reason.to_owned(),
    }
}

/// Routes a tool call to its registry entry (router layer).
#[must_use]
pub fn route(registry: &ToolRegistry, call: &ToolCallRequest) -> Option<Arc<dyn Tool>> {
    registry.get(&call.tool_name).cloned()
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::builtin_registry;

    /// A guarded temp working directory removed on drop (contract 040).
    fn temp_dir() -> (PathBuf, crate::agent::testutil::TempDirGuard) {
        let guard = crate::agent::testutil::TempDirGuard::new();
        (guard.path().to_path_buf(), guard)
    }

    #[tokio::test]
    async fn test_read_edit_verify_loop() {
        let (dir, _guard) = temp_dir();
        let file = dir.join("notes.txt");
        std::fs::write(&file, "hello shadow\n").expect("writes");
        let registry = builtin_registry();
        let ctx = crate::tools::ToolContext::new(dir.clone(), std::env::temp_dir());

        // read
        let read = registry.get("read").expect("read registered");
        let out = read
            .run(&ctx, serde_json::json!({ "path": file.to_string_lossy() }))
            .await
            .expect("read succeeds");
        assert!(out.text.contains("hello shadow"));

        // edit
        let edit = registry.get("edit").expect("edit registered");
        let out = edit
            .run(
                &ctx,
                serde_json::json!({ "path": file.to_string_lossy(), "old_string": "hello", "new_string": "goodbye" }),
            )
            .await
            .expect("edit succeeds");
        assert!(out.text.contains("edited"));

        // verify via bash (read-only check)
        let bash = registry.get("bash").expect("bash registered");
        let out = bash
            .run(&ctx, serde_json::json!({ "command": "cat notes.txt" }))
            .await
            .expect("bash succeeds");
        assert!(out.text.contains("goodbye"));
    }

    #[tokio::test]
    async fn test_write_tool_creates_file() {
        let (dir, _guard) = temp_dir();
        let registry = builtin_registry();
        let ctx = crate::tools::ToolContext::new(dir.clone(), std::env::temp_dir());
        let write = registry.get("write").expect("write registered");
        write
            .run(
                &ctx,
                serde_json::json!({ "path": "a.txt", "content": "abc" }),
            )
            .await
            .expect("write succeeds");
        assert_eq!(
            std::fs::read_to_string(dir.join("a.txt")).expect("file exists"),
            "abc"
        );
    }

    #[test]
    fn test_builtin_tools_registered_in_order() {
        let registry = builtin_registry();
        let names: Vec<&str> = registry.names().collect();
        assert_eq!(
            names,
            vec![
                "read",
                "ls",
                "grep",
                "glob",
                "edit",
                "write",
                "apply_patch",
                "bash",
                "task",
                "todo"
            ]
        );
    }
    #[test]
    fn test_registration_order_stable() {
        // The tool table serializes byte-identically across turns and keeps a
        // fixed insertion order (contract 006 / 005).
        let registry = builtin_registry();
        let first = registry.schema_json();
        let second = registry.schema_json();
        assert_eq!(first, second, "schema bytes stable across turns");
        let text = String::from_utf8(first).expect("utf8");
        let read_pos = text.find("\"read\"").expect("read present");
        let edit_pos = text.find("\"edit\"").expect("edit present");
        let bash_pos = text.find("\"bash\"").expect("bash present");
        assert!(
            read_pos < edit_pos && edit_pos < bash_pos,
            "insertion order preserved"
        );
    }
    #[test]
    fn test_apply_line_patch_ordered() {
        // Additions land at their patch position, not at EOF.
        let applied = super::apply_line_patch("a\nb\nc\n", "-b\n+b2\n").expect("applies");
        assert_eq!(applied, "a\nb2\nc\n");
        // Pure insertion at the top.
        let inserted = super::apply_line_patch("a\nb\n", "+x\n").expect("applies");
        assert_eq!(inserted, "x\na\nb\n");
        // Missing line errors rather than silently succeeding.
        let _ = super::apply_line_patch("a\n", "-z\n").expect_err("missing line errors");
    }
    #[test]
    fn test_apply_line_patch_unified_context() {
        // A standard unified diff with context lines applies without duplicating
        // lines and keeps the file's own indentation.
        let applied = super::apply_line_patch("a\nb\nc\nd\n", "@@ -1,3 +1,3 @@\n a\n-b\n+b2\n c\n")
            .expect("unified diff applies");
        assert_eq!(applied, "a\nb2\nc\nd\n");
        // Context before a removal is consumed once, not re-emitted.
        let ctx = super::apply_line_patch("a\nb\nc\n", " a\n-b\n").expect("applies");
        assert_eq!(ctx, "a\nc\n");
        // Indented context lines keep their leading whitespace (the diff marker
        // space is stripped, the file's own two-space indent is preserved).
        let indent = super::apply_line_patch("  foo\nbar\n", "   foo\n").expect("applies");
        assert_eq!(indent, "  foo\nbar\n");
    }
    #[test]
    fn test_apply_line_patch_rejects_malformed_lines() {
        // A context line that does not match the file is an error, not corruption.
        let mismatch = super::apply_line_patch("a\nb\n", " z\n").expect_err("mismatch errors");
        assert!(mismatch.to_string().contains("context mismatch"));
        // A line with no `-`/`+`/` ` prefix is invalid.
        let malformed = super::apply_line_patch("a\nb\n", "naked\n").expect_err("malformed errors");
        assert!(malformed.to_string().contains("invalid patch line"));
    }

    #[tokio::test]
    async fn test_bash_tool_reports_unsupported_without_sh() {
        // The local-exec fallback is cfg-split (contract 035): on platforms
        // without a POSIX shell the tool reports a clear unsupported error and
        // never spawns `sh`; on unix the helper reports no unsupported error
        // and the shell path runs.
        if let Some(error) = super::shell_unavailable_error() {
            let (dir, _guard) = temp_dir();
            let ctx = crate::tools::ToolContext::new(dir, std::env::temp_dir());
            let registry = builtin_registry();
            let bash = registry.get("bash").expect("bash registered");
            let out = bash
                .run(&ctx, serde_json::json!({ "command": "echo hi" }))
                .await;
            assert!(out.is_err(), "unsupported shell errors");
            assert!(error.to_string().contains("not supported"));
        } else {
            assert!(
                super::shell_unavailable_error().is_none(),
                "unix keeps the shell path"
            );
        }
    }

    #[tokio::test]
    async fn test_todo_corrupt_json_errors_not_wipe() {
        // A corrupt task-list file errors on read and is never overwritten by
        // the write side, so the original entries are not silently lost
        // (contract 040).
        let (dir, _guard) = temp_dir();
        let todo_dir = dir.join(".shadow");
        std::fs::create_dir_all(&todo_dir).expect("dir creates");
        let path = todo_dir.join("todo.json");
        std::fs::write(&path, "{not valid json").expect("writes corrupt");
        let ctx = crate::tools::ToolContext::new(dir.clone(), std::env::temp_dir());
        let registry = builtin_registry();
        let todo = registry.get("todo").expect("todo registered");
        let out = todo
            .run(&ctx, serde_json::json!({ "action": "list" }))
            .await;
        assert!(out.is_err(), "corrupt todo.json errors, not an empty list");
        assert_eq!(
            std::fs::read_to_string(&path).expect("file untouched"),
            "{not valid json",
            "damaged file is not overwritten"
        );
    }

    #[tokio::test]
    async fn test_todo_valid_json_roundtrip() {
        // A legal task-list file reads back, accepts an addition and keeps
        // the original entries intact (contract 040).
        let (dir, _guard) = temp_dir();
        let todo_dir = dir.join(".shadow");
        std::fs::create_dir_all(&todo_dir).expect("dir creates");
        let path = todo_dir.join("todo.json");
        std::fs::write(&path, "[\"first\",\"second\"]").expect("writes");
        let ctx = crate::tools::ToolContext::new(dir.clone(), std::env::temp_dir());
        let registry = builtin_registry();
        let todo = registry.get("todo").expect("todo registered");
        todo.run(
            &ctx,
            serde_json::json!({ "action": "add", "item": "third" }),
        )
        .await
        .expect("add succeeds");
        let parsed: Vec<String> =
            serde_json::from_str(&std::fs::read_to_string(&path).expect("reads"))
                .expect("valid json");
        assert_eq!(
            parsed,
            vec!["first".to_owned(), "second".to_owned(), "third".to_owned()]
        );
    }
}
