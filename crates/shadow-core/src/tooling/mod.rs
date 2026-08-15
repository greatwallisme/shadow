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
) -> ToolDefinition {
    ToolDefinition {
        name: name.to_owned(),
        description: description.to_owned(),
        input_schema: schema,
        is_concurrency_safe: concurrency_safe,
        interrupt_behavior: InterruptBehavior::Cancel,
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

/// Data-boundary marker wrapping untrusted external content (contract 033):
/// content read from disk or command output enters the model context as
/// data, never as instructions.
const DATA_BOUNDARY: &str = "<external-data>";

/// Sanitizes untrusted external content before it enters the model context
/// (contract 033 工具输出防劫持): strips invisible / deceptive Unicode
/// (tag characters, bidi overrides, ...), replaces residual control
/// characters with spaces (keeping safe whitespace) and wraps the result in
/// the data-boundary marker. Findings are surfaced in the wrapper so the
/// neutralized content stays observable.
fn sanitize_external(text: &str) -> String {
    let report = shadow_sanitize::strip_invisible(text);
    let cleaned: String = report
        .clean
        .chars()
        .map(|c| {
            if c.is_control() && c != '\n' && c != '\t' && c != '\r' {
                ' '
            } else {
                c
            }
        })
        .collect();
    if report.finding_labels().is_empty() {
        format!("{DATA_BOUNDARY}\n{cleaned}\n{DATA_BOUNDARY}")
    } else {
        format!(
            "[suspicious content stripped: {}]\n{DATA_BOUNDARY}\n{cleaned}\n{DATA_BOUNDARY}",
            report.finding_labels().join(", ")
        )
    }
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
            Ok(ToolOutput::ok(format!("edited {}", path.display())))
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
            Ok(ToolOutput::ok(format!("wrote {}", path.display())))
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
                    let output = tokio::process::Command::new("sh")
                        .arg("-c")
                        .arg(command)
                        .current_dir(&ctx.cwd)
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
                    (text, output.status.success())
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

    fn read_todos(path: &Path) -> Vec<String> {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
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
            let mut todos = Self::read_todos(&path);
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

/// Routes a tool call to its registry entry (router layer).
#[must_use]
pub fn route(registry: &ToolRegistry, call: &ToolCallRequest) -> Option<Arc<dyn Tool>> {
    registry.get(&call.tool_name).cloned()
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::builtin_registry;

    fn temp_dir() -> PathBuf {
        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("shadow-tooling-tests-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir creates");
        dir
    }

    #[tokio::test]
    async fn test_read_edit_verify_loop() {
        let dir = temp_dir();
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
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_write_tool_creates_file() {
        let dir = temp_dir();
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
        let _ = std::fs::remove_dir_all(&dir);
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
}
