use std::path::Path;
use std::path::PathBuf;

use pretty_assertions::assert_eq;
use viy_testkit::scratch::ScratchDir;

use super::*;

#[test]
fn file_tool_and_write_gates_use_the_same_set() {
    let ws = Path::new("/ws");
    for n in ["secrets.json", "id_rsa", "deploy.pem"] {
        assert!(secret_reason(&ws.join(n)).is_some(), "{n}");
        assert!(protected_reason(&ws.join(n), ws, ws, &[]).is_some(), "{n}");
    }
    assert_eq!(secret_reason(&ws.join("main.py")), None);
}

#[test]
fn protected_names_of_both_tools() {
    let ws = Path::new("/ws");
    let reason = |p: &str| protected_reason(&ws.join(p), ws, ws, &[]);
    assert_eq!(
        reason(".git/config").as_deref(),
        Some(".git runs or configures code outside the sandbox")
    );
    assert!(reason("vendor/lib/.git/hooks/pre-commit").is_some());
    assert!(reason(".rpctl/config").is_some());
    assert!(reason(".viy/config").is_some());
    assert_eq!(reason("rp").as_deref(), Some("rp runs outside the sandbox"));
    assert_eq!(
        reason("viy").as_deref(),
        Some("viy runs outside the sandbox")
    );
    assert_eq!(reason("sub/viy"), None);
    assert_eq!(
        reason("rpctl.egg-info/PKG-INFO"),
        None,
        "only the root's egg-info dir itself"
    );
    assert!(reason("rpctl.egg-info").is_some());
    assert_eq!(
        reason("sub/.envrc").as_deref(),
        Some("direnv runs it when you cd into the directory")
    );
    assert_eq!(
        protected_reason(Path::new("/elsewhere/x"), ws, ws, &[]).as_deref(),
        Some("it is outside the workspace")
    );
    assert_eq!(
        protected_reason(
            &ws.join("tool/bin/viy"),
            ws,
            ws,
            &[PathBuf::from("/ws/tool")]
        )
        .as_deref(),
        Some("it is the rp client's own code")
    );
    assert_eq!(reason("src/main.rs"), None);
}

#[test]
fn hooks_path_inside_the_project_is_protected() {
    let scratch = ScratchDir::new("guard-hooks").unwrap();
    let ws = scratch.path();
    let git = |args: &[&str]| {
        std::process::Command::new("git")
            .arg("-C")
            .arg(ws)
            .args(args)
            .output()
            .unwrap()
    };
    git(&["init", "-q"]);
    let dot_git = ws.join(".git");
    assert_eq!(git_hooks_dir(&dot_git, ws), None);
    git(&["config", "core.hooksPath", ".githooks"]);
    assert_eq!(git_hooks_dir(&dot_git, ws), Some(ws.join(".githooks")));
    assert!(
        protected_reason(&ws.join(".githooks/pre-commit"), ws, ws, &[])
            .unwrap()
            .contains("hooks directory")
    );
    git(&["config", "core.hooksPath", "/elsewhere"]);
    assert_eq!(git_hooks_dir(&dot_git, ws), None);
}

/// Runs git in `dir`, which must succeed.
fn git_in(dir: &Path, args: &[&str]) {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
}

#[test]
fn hooks_of_every_repository_in_the_workspace_are_protected() {
    let scratch = ScratchDir::new("guard-nested-hooks").unwrap();
    let ws = &std::fs::canonicalize(scratch.path()).unwrap();
    let hooked = |p: &str| {
        protected_reason(&ws.join(p), ws, ws, &[]).is_some_and(|r| r.contains("hooks directory"))
    };
    // A clone whose hooks are in the folder around it, and one with its own.
    for (repo, hooks) in [
        ("code", ws.join("hooks").display().to_string()),
        ("deep/er/sub", ".githooks".into()),
    ] {
        std::fs::create_dir_all(ws.join(repo)).unwrap();
        git_in(&ws.join(repo), &["init", "-q"]);
        git_in(&ws.join(repo), &["config", "core.hooksPath", &hooks]);
    }
    // A submodule: its .git is a file.
    std::fs::create_dir_all(ws.join("mod")).unwrap();
    git_in(
        &ws.join("mod"),
        &["init", "-q", "--separate-git-dir", "../module.git"],
    );
    git_in(&ws.join("mod"), &["config", "core.hooksPath", "h"]);
    assert!(ws.join("mod/.git").is_file());

    for p in [
        "hooks/pre-commit",
        "deep/er/sub/.githooks/pre-commit",
        "mod/h/pre-commit",
    ] {
        assert!(hooked(p), "{p}");
    }
    for p in ["code/a.rs", ".githooks/pre-commit", "deep/h/x", "h/x"] {
        assert_eq!(protected_reason(&ws.join(p), ws, ws, &[]), None, "{p}");
    }
}

#[test]
fn hooks_of_a_repository_around_the_workspace_are_protected() {
    let scratch = ScratchDir::new("guard-outer-hooks").unwrap();
    let repo = std::fs::canonicalize(scratch.path()).unwrap();
    let ws = &repo.join("web");
    std::fs::create_dir_all(ws).unwrap();
    git_in(&repo, &["init", "-q"]);
    git_in(&repo, &["config", "core.hooksPath", "web/.husky"]);
    assert!(protected_reason(&ws.join(".husky/pre-commit"), ws, ws, &[]).is_some());
    assert_eq!(protected_reason(&ws.join("a.js"), ws, ws, &[]), None);
    // The workspace is the hooks folder, or lies in it.
    for hooks in ["web", "."] {
        git_in(&repo, &["config", "core.hooksPath", hooks]);
        for project in [&repo, ws] {
            assert_eq!(
                protected_reason(&ws.join("pre-commit"), ws, project, &[]).is_some(),
                hooks == "web",
                "{hooks}"
            );
        }
    }
    let inner = &ws.join("inner");
    std::fs::create_dir_all(inner).unwrap();
    git_in(&repo, &["config", "core.hooksPath", "web"]);
    assert!(protected_reason(&inner.join("x"), inner, inner, &[]).is_some());
}

#[test]
fn workspaces_that_cannot_be_confined() {
    let home = Path::new("/home/me");
    let rules = Path::new("/home/me/.config/viy/approval.rules");
    let problem = |ws: &str| workspace_problem(Path::new(ws), home, rules);
    assert!(problem("/").unwrap().contains("whole home directory"));
    assert!(problem("/home").unwrap().contains("whole home directory"));
    assert!(
        problem("/home/me")
            .unwrap()
            .contains("whole home directory")
    );
    assert!(
        problem("/home/me/.ssh/x")
            .unwrap()
            .contains("is inside /home/me/.ssh")
    );
    assert_eq!(problem("/home/me/project"), None);
    let inside = workspace_problem(
        Path::new("/srv/p"),
        home,
        Path::new("/srv/p/approval.rules"),
    );
    assert!(inside.unwrap().contains("approval rules file"));
}

/// `protected_reason` against its recorded answers on generated paths in a
/// scratch workspace (kb d226): viy protects wherever the recording does, with
/// the recorded reason, and more only for viy's names.
#[test]
fn protected_reason_never_less_strict() {
    use serde_json::Value;
    use serde_json::json;
    use viy_testkit::fuzz::Gen;
    use viy_testkit::oracle::Oracle;
    use viy_testkit::oracle::Outcome;

    let scratch = ScratchDir::new("guard-oracle").unwrap();
    let mut oracle = Oracle::recorded_in(
        "viy-tools/guard.protected_reason_never_less_strict",
        scratch.path(),
    )
    .unwrap();
    let mut g = Gen::default();
    let ws = scratch.path().join("ws");
    std::fs::create_dir_all(ws.join(".git")).unwrap();
    let parts = [
        ".git",
        ".venv",
        "venv",
        ".rpctl",
        ".viy",
        ".vscode",
        ".idea",
        "rp",
        "viy",
        "pyproject.toml",
        "setup.py",
        "Makefile",
        ".envrc",
        "x.egg-info",
        "src",
        "a.py",
        ".env",
        ".env.example",
        "secrets.json",
        "id_rsa.pub",
        "..",
        ".",
        "PEM.KEY",
        "",
    ];
    let mut extra = 0;
    for case in 0..3000 {
        let n = 1 + g.below(3);
        let rel: Vec<&str> = (0..n).map(|_| *g.pick(&parts)).collect();
        let path = ws.join(rel.join("/"));
        let theirs = oracle
            .call(
                "sandbox.protected_reason",
                json!([
                    path.to_str().unwrap(),
                    ws.to_str().unwrap(),
                    ws.to_str().unwrap()
                ]),
                json!({}),
            )
            .unwrap()
            .outcome;
        let Outcome::Returned(theirs) = theirs else {
            panic!("{path:?}: {theirs:?}");
        };
        let ours = protected_reason(&path, &ws, &ws, &[]);
        let at = format!("case {case}: {path:?}");
        match (&ours, theirs) {
            (Some(o), Value::String(t)) if o.contains(".viy") || o.starts_with("viy ") => {
                // viy's own name found first; the recorded reason is another.
                assert!(!t.is_empty(), "{at}");
            }
            (_, Value::String(t)) => assert_eq!(ours.as_deref(), Some(t.as_str()), "{at}"),
            (Some(o), Value::Null) => {
                assert!(o.contains(".viy") || o.starts_with("viy "), "{at}: {o}");
                extra += 1;
            }
            (None, Value::Null) => {}
            (_, other) => panic!("{at}: {other}"),
        }
    }
    eprintln!("protected_reason: {extra} paths only viy's names protect");
}

/// viy's source tree, when the binary was built in one: its build inputs
/// are the client's code (found by the WP 4.5 review).
#[test]
fn a_source_tree_and_its_build_inputs() {
    assert_eq!(
        source_tree(Path::new("/r/target/debug/viy")),
        Some(Path::new("/r"))
    );
    assert_eq!(source_tree(Path::new("/usr/local/bin/viy")), None);
    let clients = [PathBuf::from("/r/Cargo.toml"), PathBuf::from("/r/.cargo")];
    let r = Path::new("/r");
    assert!(protected_reason(&r.join(".cargo/config.toml"), r, r, &clients).is_some());
    assert!(protected_reason(&r.join("Cargo.toml"), r, r, &clients).is_some());
}
