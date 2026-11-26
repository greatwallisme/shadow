//! Witnesses for the reclamation rules.

use super::*;

/// A family unique to one test, so concurrent tests never reap each other.
fn family(tag: &str) -> String {
    format!("shadow-testkit-{tag}-{}", std::process::id())
}

/// Polls `condition` for up to ten seconds, returning whether it held.
// Every caller is inside a `cfg(target_os = "linux")` test (the parent-death
// and reclaim faces), so the helper is gated with them.
#[cfg(target_os = "linux")]
fn eventually(mut condition: impl FnMut() -> bool) -> bool {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        if condition() {
            return true;
        }
        if std::time::Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

#[test]
fn test_tempdir_cleans_on_drop() {
    let dir = TempDir::new(&family("drop"));
    std::fs::write(dir.path().join("file.txt"), "x").expect("file writes");
    let path = dir.path().to_path_buf();
    assert!(
        path.exists(),
        "fixture premise: the directory exists while held"
    );
    drop(dir);
    assert!(
        !path.exists(),
        "the directory is gone after the guard drops"
    );
}

#[test]
fn test_tempdir_cleans_on_panic_unwind() {
    // `Drop` runs during unwinding, which is what makes a failing assertion
    // leak nothing. Panic is `unwind` in this workspace (the release profile
    // documents that `panic = "abort"` would skip terminal restoration).
    let leaked = std::sync::Arc::new(std::sync::Mutex::new(None));
    let capture = std::sync::Arc::clone(&leaked);
    let result = std::panic::catch_unwind(move || {
        let dir = TempDir::new(&family("panic"));
        std::fs::write(dir.path().join("file.txt"), "x").expect("file writes");
        *capture.lock().expect("lock") = Some(dir.path().to_path_buf());
        std::panic::panic_any("simulated assertion failure");
    });
    assert!(result.is_err(), "the simulated failure propagates");
    let path = leaked
        .lock()
        .expect("lock")
        .clone()
        .expect("path captured before the panic");
    assert!(!path.exists(), "the guard cleaned up during unwind");
}

#[test]
fn test_tempdir_paths_are_unique_within_a_family() {
    let family = family("unique");
    let first = TempDir::new(&family);
    std::fs::write(first.path().join("first.txt"), "kept").expect("writes");
    let second = TempDir::new(&family);
    assert_ne!(
        first.path(),
        second.path(),
        "two fixtures of one family must not share a path"
    );
    assert!(
        first.path().join("first.txt").exists(),
        "creating the second fixture must not disturb the first"
    );
}

#[test]
fn test_tempdir_name_encodes_owner_and_family() {
    let family = family("shape");
    let dir = TempDir::new(&family);
    let name = dir
        .path()
        .file_name()
        .and_then(|n| n.to_str())
        .expect("utf-8 name")
        .to_owned();
    let marker = format!("{family}-p");
    assert!(
        name.starts_with(&marker),
        "the name leads with the family and the `-p` marker: {name}"
    );
    assert!(
        name[marker.len()..].starts_with(&std::process::id().to_string()),
        "the owner pid follows the marker: {name}"
    );
    assert!(
        is_owned_name(&family, OsStr::new(&name)),
        "the reaper's shape rule must accept a directory this constructor made"
    );
}

#[test]
fn test_reap_removes_only_dead_owner_dirs() {
    let family = family("reap");
    reap_stale(&family);

    // A guaranteed-dead pid: spawn a trivial child and reap it.
    let mut doomed = Command::new("true").spawn().expect("probe child spawns");
    let dead_pid = doomed.id();
    let _ = doomed.wait();
    assert!(
        !pid_alive(dead_pid),
        "fixture premise: the probe pid is gone"
    );

    let temp = std::env::temp_dir();
    let dead_dir = temp.join(format!("{family}-p{dead_pid}-0"));
    let live_dir = temp.join(format!("{family}-p{}-0", std::process::id()));
    let foreign_dir = temp.join(format!("{family}-x{dead_pid}-0"));
    for dir in [&dead_dir, &live_dir, &foreign_dir] {
        std::fs::create_dir_all(dir).expect("probe dir creates");
    }

    let removed = reap_stale(&family);
    assert_eq!(removed, 1, "exactly the dead owner's directory is removed");
    assert!(!dead_dir.exists(), "a dead owner's directory is gone");
    assert!(
        live_dir.exists(),
        "a LIVE owner's directory must never be touched — a concurrent test \
         binary owns it"
    );
    assert!(
        foreign_dir.exists(),
        "only the `-p<pid>` shape is a reap candidate; the family prefix alone \
         does not authorize deletion"
    );

    let _ = std::fs::remove_dir_all(&live_dir);
    let _ = std::fs::remove_dir_all(&foreign_dir);
}

#[test]
fn test_reap_runs_at_creation_not_at_exit() {
    // The debris of a `SIGKILL`ed run cannot be removed by a guard: the
    // process that would run it is gone. Creation is the one point every run
    // reaches, so the debris must be gone as a SIDE EFFECT of building a
    // fixture — no explicit reap call in this test.
    let family = family("at-creation");
    reap_stale(&family);

    let mut doomed = Command::new("true").spawn().expect("probe child spawns");
    let dead_pid = doomed.id();
    let _ = doomed.wait();
    let stale = std::env::temp_dir().join(format!("{family}-p{dead_pid}-7"));
    std::fs::create_dir_all(&stale).expect("stale dir creates");
    assert!(stale.exists(), "fixture premise: the stale dir exists");

    let _fresh = TempDir::new(&family);
    assert!(
        !stale.exists(),
        "creating a fixture of the family must reap the previous run's debris"
    );
}

#[test]
fn test_is_owned_name_accepts_only_the_owned_shape() {
    let family = "shadow-testkit-shape-rule";
    for good in [
        format!("{family}-p12"),
        format!("{family}-p12-0"),
        format!("{family}-p4294967295-99"),
    ] {
        assert!(
            is_owned_name(family, OsStr::new(&good)),
            "owned shape must be accepted: {good}"
        );
    }
    for bad in [
        format!("{family}-x12-0"),
        format!("{family}-p"),
        format!("{family}-pid-0"),
        format!("{family}-p12abc-0"),
        format!("{family}-p99999999999-0"),
    ] {
        assert!(
            !is_owned_name(family, OsStr::new(&bad)),
            "a prefix match alone must not authorize deletion: {bad}"
        );
    }
}

#[test]
#[cfg(target_os = "linux")]
fn test_parent_death_signal_kills_child() {
    // The armed child must not survive its parent. Killing the direct child
    // exercises the same kernel path as the test binary dying: the kernel
    // delivers SIGKILL because the parent went away.
    let dir = TempDir::new(&family("pdeath"));
    let pid_file = dir.path().join("child.pid");
    let mut command = Command::new("sh");
    command
        .arg("-c")
        .arg(format!("echo $$ > '{}'; sleep 300", pid_file.display()))
        .stdout(std::process::Stdio::null());
    die_with_parent(&mut command);
    let mut child = command.spawn().expect("child spawns");

    assert!(
        eventually(|| pid_file.exists()),
        "the child must write its pid before sleeping"
    );
    let pid: u32 = std::fs::read_to_string(&pid_file)
        .expect("child wrote its pid")
        .trim()
        .parse()
        .expect("pid parses");
    assert!(pid_alive(pid), "fixture premise: the child is running");

    let _ = child.kill();
    let _ = child.wait();

    assert!(
        eventually(|| !pid_alive(pid)),
        "the armed child must not outlive its parent as a PPID-1 orphan"
    );
}

#[test]
#[cfg(target_os = "linux")]
fn test_parent_death_race_check_exits_when_reparented() {
    // Arming against a parent that is not the real one simulates the
    // fork→arming window: `PDEATHSIG` will never fire for a death that
    // already happened, so the child must exit instead of living on.
    let dir = TempDir::new(&family("pdeath-race"));
    let marker = dir.path().join("survived.txt");
    let mut command = Command::new("sh");
    command
        .arg("-c")
        .arg(format!("touch '{}'; sleep 300", marker.display()))
        .stdout(std::process::Stdio::null());
    // A pid that is certainly neither ours nor the forked child's parent.
    let mut wrong = Command::new("true").spawn().expect("probe spawns");
    let wrong_pid = wrong.id();
    let _ = wrong.wait();
    arm_parent_death(&mut command, wrong_pid);

    let status = command.status().expect("child runs");
    assert!(
        !status.success(),
        "a child that finds itself reparented must exit non-zero, got {status}"
    );
    assert!(
        !marker.exists(),
        "the child must exit before doing any work; otherwise it is the orphan \
         the race check exists to prevent"
    );
}

#[test]
fn test_parent_death_noop_without_the_primitive() {
    // The arming call must be usable on every platform and must return the
    // command so a spawn chain reads the same on both faces. Where the
    // primitive is absent the child simply runs to completion — no compile
    // failure, and no silent claim that a signal was armed.
    let mut command = Command::new("true");
    let returned = die_with_parent(&mut command);
    let status = returned.status().expect("child runs");
    assert!(status.success(), "the no-op arm must not break the spawn");
}

#[test]
#[cfg(target_os = "linux")]
fn test_reclaim_kills_processes_before_removing() {
    // Removal alone leaves the process; killing alone leaves the directory.
    // The needle is the directory path, which is what appears in the victim's
    // command line.
    let dir = TempDir::new(&family("reclaim"));
    let root = dir.path().to_path_buf();
    let mut victim = Command::new("sh");
    victim
        .arg("-c")
        .arg(format!("sleep 300 # {}", root.display()))
        .stdout(std::process::Stdio::null());
    let mut victim = victim.spawn().expect("needle victim spawns");
    let victim_pid = victim.id();

    assert!(
        eventually(|| {
            processes_naming(&root)
                .expect("process table readable")
                .contains(&victim_pid)
        }),
        "fixture premise: the victim's command line names the directory"
    );

    // Reclaim the guard's own directory: the removal is the behaviour under
    // test, and the guard's later drop finds nothing to do.
    let (signalled, removed) = reclaim_with_processes(&root).expect("reclaim runs");
    assert!(signalled >= 1, "at least the victim was signalled");
    assert!(removed, "the directory was removed");
    assert!(!root.exists(), "the directory is gone");

    assert!(
        eventually(|| {
            !processes_naming(&root)
                .expect("process table readable")
                .contains(&victim_pid)
        }),
        "the victim must be gone once the reclaim returned"
    );
    let _ = victim.wait();
}

#[test]
fn test_no_fixture_returns_a_fake_guard() {
    // `(PathBuf, ())` is the shape that made twelve call sites read as
    // guarded while nothing owned the directory: cleanup lived at the end of
    // each test body, which an unwinding assertion skips. The two-element
    // tuple with a unit second element is the tell, and it must not reappear.
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root");
    let mut offenders = Vec::new();
    for path in rust_sources_under(&workspace.join("crates")) {
        let source = std::fs::read_to_string(&path).expect("source readable");
        // Comments may NAME the old shape (the fix's own documentation does),
        // so only executable lines count.
        let code: String = source
            .lines()
            .filter(|line| !line.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n");
        // The needle is assembled, not written: a literal here would make the
        // guard flag its own source (it scans this file too).
        let unit_slot = format!("(PathBuf, {unit})", unit = "()");
        let qualified = format!("(std::path::PathBuf, {unit})", unit = "()");
        if code.contains(&unit_slot) || code.contains(&qualified) {
            offenders.push(path.display().to_string());
        }
    }
    assert!(
        offenders.is_empty(),
        "a fixture must return a real guard, not a unit placeholder: {offenders:?}"
    );
}

#[test]
fn test_temp_fixture_helpers_return_owning_guards() {
    // A helper that hands out a bare `PathBuf` for a directory it created
    // makes every caller responsible for its own teardown. Helpers may take a
    // path as a pure argument, but a `temp_*` constructor that RETURNS a path
    // is the shape that leaked (shadow-core's `read_state` tests did exactly
    // this across twenty call sites).
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root");
    let mut offenders = Vec::new();
    for path in rust_sources_under(&workspace.join("crates")) {
        let source = std::fs::read_to_string(&path).expect("source readable");
        for line in source.lines() {
            let trimmed = line.trim();
            let returns_bare_path = trimmed.starts_with("fn temp_")
                && (trimmed.ends_with("-> PathBuf {")
                    || trimmed.ends_with("-> std::path::PathBuf {"));
            if returns_bare_path {
                offenders.push(format!("{}: {trimmed}", path.display()));
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "a temp fixture constructor must return a guard, not a bare path: {offenders:?}"
    );
}

/// Collects every `.rs` file under `dir`, recursively.
fn rust_sources_under(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return out;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            out.extend(rust_sources_under(&path));
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
    out
}

#[test]
fn test_wait_until_returns_the_observed_value() {
    // The positive face: the wait returns the SAME value its predicate saw, so
    // the caller asserts against the observation that satisfied it rather than
    // re-reading a state that may have moved on.
    let mut polls = 0;
    let value = wait_until("the counter reaches three", DEFAULT_WAIT, || {
        polls += 1;
        if polls < 3 { None } else { Some(polls) }
    });
    assert_eq!(
        value, 3,
        "the returned value is the predicate's observation"
    );
}

#[test]
fn test_wait_until_survives_a_huge_delay() {
    // The reason this primitive exists: a delay far longer than any hand-picked
    // `sleep` must still pass. The old `sleep(50ms); assert!` shape fails here
    // by construction; polling does not.
    let ready = std::time::Instant::now() + std::time::Duration::from_millis(600);
    let observed = wait_until(
        "the delayed flag flips",
        std::time::Duration::from_secs(5),
        || (std::time::Instant::now() >= ready).then_some(true),
    );
    assert!(
        observed,
        "a condition slower than any fixed sleep still succeeds"
    );
}

#[test]
fn test_wait_until_reports_the_missed_observation() {
    // The failure path must carry the last observation: "deadline passed" alone
    // tells the operator nothing about what the wait actually saw.
    let outcome = std::panic::catch_unwind(|| {
        wait_until(
            "an impossible condition",
            std::time::Duration::from_millis(80),
            || None::<&str>,
        )
    });
    let message = outcome.expect_err("an unmet wait must panic");
    let text = message
        .downcast_ref::<String>()
        .cloned()
        .unwrap_or_else(|| "not a string payload".to_owned());
    assert!(
        text.contains("an impossible condition") && text.contains("not observed within"),
        "the failure names the wait that timed out: {text}"
    );
}

#[test]
fn test_assert_stays_absent_holds_a_full_window() {
    // The negative face: a claim that something must NOT happen is worthless
    // unless the window is long enough for it to have happened. A flag that
    // flips AFTER the window is the proof the window was actually held.
    let flipped = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let writer = {
        let flipped = std::sync::Arc::clone(&flipped);
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(120));
            flipped.store(true, std::sync::atomic::Ordering::SeqCst);
        })
    };
    assert_stays_absent(
        "the flag stays down",
        std::time::Duration::from_millis(60),
        || {
            flipped
                .load(std::sync::atomic::Ordering::SeqCst)
                .then_some(())
        },
    );
    writer.join().expect("writer joins");
}

#[test]
fn test_assert_stays_absent_fails_the_moment_its_effect_lands() {
    // And it must fail as soon as the effect appears, not at the window's end:
    // a "must not happen" that only reports after the whole budget wastes the
    // operator's time on a condition already known to be violated.
    let outcome = std::panic::catch_unwind(|| {
        assert_stays_absent(
            "nothing appears",
            std::time::Duration::from_secs(10),
            || Some(()),
        )
    });
    let message = outcome.expect_err("a violated absence must panic");
    let text = message
        .downcast_ref::<String>()
        .cloned()
        .unwrap_or_else(|| "not a string payload".to_owned());
    assert!(
        text.contains("nothing appears"),
        "the failure names what was observed: {text}"
    );
}
/// The `async` twin must yield between polls, or a producer on the same
/// runtime can never satisfy the condition it is being waited on for.
///
/// The witness is structural, not a timing guess: the producer is a task on
/// THIS runtime, so a blocking poll cannot let it run at all and the wait
/// times out deterministically. That is exactly the failure the blocking
/// forms cause inside a `#[tokio::test]`, and why the async faces exist.
#[tokio::test]
async fn test_wait_until_async_lets_a_same_runtime_task_make_progress() {
    let counter = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
    let producer = std::sync::Arc::clone(&counter);
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        producer.store(4, std::sync::atomic::Ordering::SeqCst);
    });
    let observed = wait_until_async(
        "the producer task stores its value",
        std::time::Duration::from_secs(5),
        || {
            let seen = counter.load(std::sync::atomic::Ordering::SeqCst);
            (seen > 0).then_some(seen)
        },
    )
    .await;
    assert_eq!(
        observed, 4,
        "the async poll must yield so the producer task runs"
    );
}

/// The negative twin, same reason: an async test's "must not happen" is
/// worthless if the producer never got scheduled at all.
///
/// The discriminating shape is a VIOLATION produced by a task on the same
/// runtime. The async form must observe it and panic; a blocking poll never
/// lets the producer run, so it would return "absent" after the whole window —
/// a false green on exactly the assertion that was supposed to catch the bug.
#[tokio::test]
async fn test_assert_stays_absent_async_observes_a_same_runtime_violation() {
    let flipped = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let producer = std::sync::Arc::clone(&flipped);
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        producer.store(true, std::sync::atomic::Ordering::SeqCst);
    });
    let watcher = std::sync::Arc::clone(&flipped);
    let outcome = tokio::spawn(async move {
        assert_stays_absent_async(
            "the flag stays down",
            std::time::Duration::from_secs(5),
            || {
                watcher
                    .load(std::sync::atomic::Ordering::SeqCst)
                    .then_some(())
            },
        )
        .await
    })
    .await;
    assert!(
        outcome.is_err(),
        "the await form must OBSERVE the task-produced violation and fail; a blocking poll \
         never schedules the producer and reports a false green"
    );
}
