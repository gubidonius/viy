use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::Command;
use std::process::Stdio;

use pretty_assertions::assert_eq;
use viy_testkit::scratch::ScratchDir;

use super::*;

/// A script `name` in a scratch folder, executable, run once so that a
/// sibling test's fork cannot leave it busy (ETXTBSY) when the test runs
/// it, as Codex's test_app_server.rs retries.
fn script(name: &str, text: &str) -> (ScratchDir, PathBuf) {
    let dir = ScratchDir::new("program").unwrap();
    let exe = dir.path().join(name);
    fs::write(&exe, text).unwrap();
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();
    for _ in 0..100 {
        let run = Command::new(&exe)
            .env_clear()
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        if !run.is_err_and(|e| e.kind() == io::ErrorKind::ExecutableFileBusy) {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    (dir, exe)
}

#[test]
fn an_absolute_path_entry_finds_an_executable_file() {
    let (dir, exe) = script("helper", "#!/bin/sh\nexit 0\n");
    let path = std::env::join_paths(["/nonexistent".as_ref(), dir.path()]).unwrap();
    assert_eq!(find_executable(Some(&path), "helper"), Some(exe.clone()));
    assert_eq!(find_executable(Some(&path), "other"), None);
    assert_eq!(find_executable(None, "helper"), None);
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(find_executable(Some(&path), "helper"), None);
}

/// rpctl's `test_tok_planted_in_the_working_directory_is_not_run`: an
/// empty or relative PATH entry does not find a program in the working
/// directory. The test does not change directory (cargo's tests share it),
/// so the relative entry leads from it to the program.
#[test]
fn a_program_planted_in_the_working_directory_is_not_found() {
    let (dir, _) = script("helper", "#!/bin/sh\nexit 0\n");
    let cwd = std::env::current_dir().unwrap();
    let mut relative = PathBuf::new();
    for _ in cwd.components().skip(1) {
        relative.push("..");
    }
    relative.push(dir.path().strip_prefix("/").unwrap());
    assert!(relative.join("helper").is_file());
    let relative = relative.into_os_string();
    let mut leading = OsString::from(":");
    leading.push(&relative);
    for path in [
        relative.clone(),
        leading,
        OsString::from(":/nonexistent"),
        OsString::new(),
    ] {
        assert_eq!(find_executable(Some(&path), "helper"), None, "{path:?}");
    }
}

#[test]
fn output_is_collected_within_the_deadline() {
    let (_dir, exe) = script("helper", "#!/bin/sh\necho out\necho err >&2\nexit 3\n");
    let child = Command::new(&exe)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let out = wait_with_timeout(child, Duration::from_secs(10)).unwrap();
    assert_eq!(out.status.code(), Some(3));
    assert_eq!(out.stdout, b"out\n");
    assert_eq!(out.stderr, b"err\n");
}

/// A program that exits while a process it started keeps its output open
/// still fails at the timeout instead of hanging, as Python's
/// `communicate(timeout=)` does.
#[test]
fn output_held_open_after_exit_times_out() {
    let (_dir, exe) = script("helper", "#!/bin/sh\n(sleep 30) &\nexit 0\n");
    let child = Command::new(&exe)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let started = Instant::now();
    let err = wait_with_timeout(child, Duration::from_secs(1)).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::TimedOut);
    assert_eq!(err.to_string(), "timed out after 1 seconds");
    assert!(started.elapsed() < Duration::from_secs(10));
}
