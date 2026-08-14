//! `shadow.process` — platform-shell process execution (contract 016).
//!
//! The only platform-specific branch in the stdlib: `cmd /C` on windows, `sh
//! -c` elsewhere. Callers use the same API on every platform.

use std::io::Read as _;

use mlua::{Lua, Table};

use crate::sandbox::SandboxError;

/// Installs the `shadow.process` module table (global tier only).
pub(super) fn install(lua: &Lua) -> Result<Table, SandboxError> {
    let process = lua.create_table()?;
    process.set(
        "run",
        lua.create_function(|_lua, command: String| {
            let output = run_shell(&command)?;
            if !output.status.success() {
                let detail = String::from_utf8_lossy(&output.stderr).trim().to_owned();
                return Err(mlua::Error::RuntimeError(if detail.is_empty() {
                    format!(
                        "process exited with status {}",
                        output.status.code().unwrap_or(-1)
                    )
                } else {
                    format!(
                        "process exited with status {}: {detail}",
                        output.status.code().unwrap_or(-1)
                    )
                }));
            }
            Ok(String::from_utf8_lossy(&output.stdout).into_owned())
        })?,
    )?;
    process.set(
        "run_with_timeout",
        lua.create_function(|_lua, (command, timeout_secs): (String, f64)| {
            run_shell_timeout(&command, timeout_secs)
        })?,
    )?;
    Ok(process)
}

/// Runs `command` through the platform shell, capturing stdout/stderr.
fn run_shell(command: &str) -> Result<std::process::Output, mlua::Error> {
    let child = shell_command(command)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(mlua::Error::external)?;
    child.wait_with_output().map_err(mlua::Error::external)
}

/// Runs `command` through the platform shell, aborting after `timeout_secs`.
///
/// The stdout/stderr pipes are drained by reader threads while the child runs,
/// so a command that produces more than the pipe buffer finishes normally
/// instead of blocking on a full pipe and being killed as a false timeout.
fn run_shell_timeout(command: &str, timeout_secs: f64) -> Result<String, mlua::Error> {
    let mut child = shell_command(command)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(mlua::Error::external)?;
    let stdout_reader = child.stdout.take().map(|mut pipe| {
        std::thread::spawn(move || {
            let mut buffer = Vec::new();
            let _ = pipe.read_to_end(&mut buffer);
            buffer
        })
    });
    let stderr_reader = child.stderr.take().map(|mut pipe| {
        std::thread::spawn(move || {
            let mut buffer = Vec::new();
            let _ = pipe.read_to_end(&mut buffer);
            buffer
        })
    });
    let deadline =
        std::time::Instant::now() + std::time::Duration::from_secs_f64(timeout_secs.max(0.0));
    let mut timed_out = false;
    let status = loop {
        if let Some(status) = child.try_wait().map_err(mlua::Error::external)? {
            break status;
        }
        if std::time::Instant::now() >= deadline {
            timed_out = true;
            // Best-effort kill (the child may already be exiting); wait for the
            // reaped status so the pipe-reader threads observe EOF.
            let _ = child.kill();
            let status = child.wait().map_err(mlua::Error::external)?;
            break status;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    let stdout = stdout_reader
        .map(|handle| handle.join().unwrap_or_default())
        .unwrap_or_default();
    let stderr = stderr_reader
        .map(|handle| handle.join().unwrap_or_default())
        .unwrap_or_default();
    if timed_out {
        return Err(mlua::Error::RuntimeError("process timed out".to_owned()));
    }
    if status.success() {
        Ok(String::from_utf8_lossy(&stdout).into_owned())
    } else {
        let detail = String::from_utf8_lossy(&stderr).trim().to_owned();
        Err(mlua::Error::RuntimeError(if detail.is_empty() {
            format!("process exited with status {}", status.code().unwrap_or(-1))
        } else {
            format!(
                "process exited with status {}: {detail}",
                status.code().unwrap_or(-1)
            )
        }))
    }
}

/// Builds the platform shell command for `command`.
fn shell_command(command: &str) -> std::process::Command {
    #[cfg(target_os = "windows")]
    {
        let mut cmd = std::process::Command::new("cmd");
        cmd.arg("/C").arg(command);
        cmd
    }
    #[cfg(not(target_os = "windows"))]
    {
        let mut cmd = std::process::Command::new("sh");
        cmd.arg("-c").arg(command);
        cmd
    }
}
