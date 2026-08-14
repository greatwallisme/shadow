//! Tests for the cross-platform `shadow.*` stdlib (contract 016).

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::sandbox::{LuaSandbox, SandboxLimits, SandboxTier};

/// Creates a unique temp root and returns a guard that removes it on drop.
fn temp_root() -> (PathBuf, TempRootGuard) {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("shadow-stdlib-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("dir creates");
    (dir.clone(), TempRootGuard { path: dir })
}

/// Removes a temp root on drop.
struct TempRootGuard {
    path: PathBuf,
}

impl Drop for TempRootGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// The 14 stdlib module names, in the contract's order.
const ALL_MODULES: [&str; 14] = [
    "fs",
    "path",
    "process",
    "http",
    "json",
    "regex",
    "glob",
    "time",
    "env",
    "terminal",
    "hashing",
    "strings",
    "compression",
    "os",
];

fn sandbox(tier: SandboxTier) -> (LuaSandbox, TempRootGuard) {
    let (root, guard) = temp_root();
    let sandbox = LuaSandbox::new(tier, &root, SandboxLimits::default()).expect("sandbox builds");
    (sandbox, guard)
}

#[test]
fn test_all_stdlib_modules_available() {
    let (sandbox, _guard) = sandbox(SandboxTier::Global);
    for name in ALL_MODULES {
        let kind = sandbox
            .eval(&format!("type(shadow.{name})"))
            .expect("module type readable");
        assert!(
            matches!(&kind, mlua::Value::String(v) if v.to_string_lossy() == "table"),
            "module `{name}` loads as a table: {kind:?}"
        );
    }
    // A representative callable from a few modules proves the tables work.
    let platform = sandbox
        .eval("shadow.os.platform()")
        .expect("os.platform callable");
    assert!(matches!(platform, mlua::Value::String(_)), "{platform:?}");
    let now = sandbox
        .eval("shadow.time.now()")
        .expect("time.now callable");
    assert!(matches!(now, mlua::Value::String(_)), "{now:?}");
}

#[test]
fn test_shadow_fs_read_write() {
    let (sandbox, _guard) = sandbox(SandboxTier::Project);
    sandbox
        .exec(r#"shadow.fs.write_file("note.txt", "round trip")"#)
        .expect("writes through shadow.fs");
    let value = sandbox
        .eval(r#"shadow.fs.read_file("note.txt")"#)
        .expect("reads back");
    assert!(
        matches!(&value, mlua::Value::String(v) if v.to_string_lossy() == "round trip"),
        "content matches: {value:?}"
    );
    // The temp root is removed by the guard on drop (cleanup).
}

#[test]
#[cfg(unix)]
fn test_shadow_fs_symlink_escape_rejected() {
    let (sandbox, _guard) = sandbox(SandboxTier::Project);
    let root = sandbox.root().to_path_buf();
    // A secret file outside the sandbox root, and an in-root symlink to it.
    let secret = std::env::temp_dir().join(format!("shadow-secret-{}", std::process::id()));
    std::fs::write(&secret, "secret-content").expect("secret writes");
    let link = root.join("leak");
    std::os::unix::fs::symlink(&secret, &link).expect("symlink creates");
    // Reading through the link must not return the outside content.
    let error = sandbox
        .eval(r#"shadow.fs.read_file("leak")"#)
        .expect_err("symlink read rejected");
    assert!(
        error.to_string().contains("escapes"),
        "rejects the read escape: {error}"
    );
    // Writing through the link must not write the outside target.
    let error = sandbox
        .eval(r#"shadow.fs.write_file("leak", "pwned")"#)
        .expect_err("symlink write rejected");
    assert!(
        error.to_string().contains("escapes"),
        "rejects the write escape: {error}"
    );
    assert_ne!(
        std::fs::read_to_string(&secret).expect("secret unchanged"),
        "pwned",
        "outside file untouched"
    );
    let _ = std::fs::remove_file(&secret);
}

#[test]
fn test_same_script_three_platforms() {
    // The script uses only the cross-platform abstractions (`shadow.fs` and
    // `shadow.path`); it produces the same result on linux / macOS / windows.
    let (sandbox, _guard) = sandbox(SandboxTier::Project);
    sandbox
        .exec(
            r#"
            local path = shadow.path.join("file.txt")
            shadow.fs.write_file(path, "content")
            assert(shadow.fs.read_file(path) == "content")
            return path
            "#,
        )
        .expect("the same script runs on every platform");
    let path = sandbox
        .eval(r#"shadow.path.join("dir", "file.txt")"#)
        .expect("join is callable");
    assert!(
        matches!(&path, mlua::Value::String(_)),
        "path joins through the abstraction: {path:?}"
    );
}

#[test]
fn test_no_platform_specific_dep() {
    // The public stdlib surface never hardcodes a platform command or path;
    // the only platform branches live in `process.rs` (the cmd-vs-sh
    // abstraction).
    let stdlib_dir = concat!(env!("CARGO_MANIFEST_DIR"), "/stdlib");
    let needles = ["/bin/", "C:\\", ".exe", "cmd /C", "sh -c"];
    for entry in std::fs::read_dir(stdlib_dir).expect("stdlib dir readable") {
        let path = entry.expect("entry").path();
        let is_rs = path.extension().is_some_and(|e| e == "rs");
        let is_process = path.file_name().is_some_and(|name| name == "process.rs");
        let is_test = path.file_name().is_some_and(|name| name == "tests.rs");
        if is_rs && !is_process && !is_test {
            let content = std::fs::read_to_string(&path).expect("stdlib source readable");
            for needle in needles {
                assert!(
                    !content.contains(needle),
                    "platform-specific `{needle}` leaked into {}",
                    path.display()
                );
            }
        }
    }
}

#[test]
fn test_shadow_process_timeout() {
    let (sandbox, _guard) = sandbox(SandboxTier::Global);
    let error = sandbox
        .exec(r#"shadow.process.run_with_timeout("sleep 5", 0.3)"#)
        .expect_err("a timed-out subprocess aborts");
    assert!(
        error.to_string().contains("timed out"),
        "clear timeout error: {error}"
    );
}

#[test]
#[cfg(unix)]
fn test_shadow_process_run_failure_surfaces() {
    let (sandbox, _guard) = sandbox(SandboxTier::Global);
    // A non-zero exit is an error, consistent with run_with_timeout.
    let error = sandbox
        .exec(r#"shadow.process.run("false")"#)
        .expect_err("failing command errors");
    assert!(
        error.to_string().contains("exited with status"),
        "names the exit status: {error}"
    );
    // A failing command's stderr is surfaced too.
    let error = sandbox
        .exec(r#"shadow.process.run("echo boom >&2; exit 3")"#)
        .expect_err("failing command with stderr errors");
    assert!(
        error.to_string().contains("boom") && error.to_string().contains("status 3"),
        "includes stderr and status: {error}"
    );
}

#[test]
#[cfg(unix)]
fn test_shadow_process_timeout_not_false_positive() {
    let (sandbox, _guard) = sandbox(SandboxTier::Global);
    // Output beyond the ~64KB pipe buffer must not stall the child into a
    // false "timed out": the pipes are drained while the process runs.
    let value = sandbox
        .eval(r#"shadow.process.run_with_timeout("yes | head -c 200000", 5)"#)
        .expect("large output completes");
    let text = match value {
        mlua::Value::String(text) => Some(text),
        _ => None,
    }
    .expect("string result");
    assert_eq!(text.to_string_lossy().len(), 200_000);
}

#[test]
fn test_shadow_compression_round_trip() {
    let (sandbox, _guard) = sandbox(SandboxTier::Project);
    // ASCII and non-ASCII content both round-trip through gzip; the compressed
    // value is a byte string, so no lossy UTF-8 corruption can occur.
    for (input, expected) in [
        ("hello world", "hello world"),
        (
            "中文内容 with \u{1F600} emoji and binary-safe bytes",
            "中文内容 with \u{1F600} emoji and binary-safe bytes",
        ),
    ] {
        let value = sandbox
            .eval(&format!(
                r#"shadow.compression.gzip_decompress(shadow.compression.gzip_compress("{}"))"#,
                input.replace('"', "\\\"")
            ))
            .expect("gzip round-trips");
        assert!(
            matches!(&value, mlua::Value::String(v) if v.to_string_lossy() == expected),
            "round trip: {value:?}"
        );
    }
}
