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
fn run_shell_timeout(command: &str, timeout_secs: f64) -> Result<String, mlua::Error> {
    let mut child = shell_command(command)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(mlua::Error::external)?;
    let deadline =
        std::time::Instant::now() + std::time::Duration::from_secs_f64(timeout_secs.max(0.0));
    loop {
        if let Some(status) = child.try_wait().map_err(mlua::Error::external)? {
            // The process finished; collect any remaining output.
            let mut stdout = String::new();
            if let Some(mut out) = child.stdout.take() {
                let _ = out.read_to_string(&mut stdout);
            }
            if status.success() {
                break Ok(stdout);
            }
            break Err(mlua::Error::RuntimeError(format!(
                "process exited with status {}",
                status.code().unwrap_or(-1)
            )));
        }
        if std::time::Instant::now() >= deadline {
            let _ = child.kill();
            return Err(mlua::Error::RuntimeError("process timed out".to_owned()));
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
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
