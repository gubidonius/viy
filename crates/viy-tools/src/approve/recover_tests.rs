use std::process::Command;

use pretty_assertions::assert_eq;
use viy_testkit::scratch::ScratchDir;

use super::*;

fn t(cd: Option<&str>, p: &str) -> Target {
    (cd.map(str::to_string), p.to_string())
}

#[test]
fn rm_targets_takes_plain_literal_rms_only() {
    assert_eq!(rm_targets("rm -rf build"), Some(vec![t(None, "build")]));
    assert_eq!(
        rm_targets("cd app && rm -f a.txt b/c.txt; rm -r -- -odd"),
        Some(vec![
            t(Some("app"), "a.txt"),
            t(Some("app"), "b/c.txt"),
            t(Some("app"), "-odd")
        ])
    );
    assert_eq!(
        rm_targets("cd /srv && cd app && rm -rf dist"),
        Some(vec![t(Some("/srv/app"), "dist")])
    );
    for cmd in [
        "rm -rf build/*",
        "rm -rf ~/x",
        "rm -rf $DIR",
        "rm -rf build | tee log",
        "rm -rf a || true",
        "rm -rf build > log",
        "rm -rf $(cat list)",
        "rm -rf build && git clean -fd",
        "mv a.txt x && rm -f x",
        "echo hi; rm -f a.txt",
        "find . -name x -delete",
        "ls -la",
        "rm",
    ] {
        assert_eq!(rm_targets(cmd), None, "{cmd}");
    }
}

/// A scratch git repository: a committed file, a committed folder, an
/// ignored build output and an ignored .env.
fn repo() -> (ScratchDir, std::path::PathBuf) {
    let s = ScratchDir::new("recover").unwrap();
    let r = s.path().join("r");
    std::fs::create_dir_all(r.join("src")).unwrap();
    let git = |args: &[&str]| {
        let ok = Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t", "-C"])
            .arg(&r)
            .args(args)
            .output()
            .unwrap()
            .status
            .success();
        assert!(ok, "git {args:?}");
    };
    git(&["init", "-q"]);
    std::fs::write(r.join("a.txt"), "a").unwrap();
    std::fs::write(r.join("src/lib.rs"), "x").unwrap();
    std::fs::write(r.join(".gitignore"), "build/\n.env\n").unwrap();
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "c"]);
    std::fs::create_dir_all(r.join("build/out")).unwrap();
    std::fs::write(r.join("build/out/x.o"), "o").unwrap();
    std::fs::write(r.join(".env"), "SECRET=1").unwrap();
    (s, r)
}

#[test]
fn recoverable_means_git_can_restore_it_or_a_build_makes_it_again() {
    let (_s, r) = repo();
    let yes = |targets: &[Target]| recoverable_here(&r, targets);
    assert!(yes(&[t(None, "a.txt")]));
    assert!(yes(&[t(None, "src")]));
    assert!(yes(&[t(Some("src"), "lib.rs")]));
    assert!(yes(&[t(None, "build")]));
    assert!(yes(&[t(None, "gone.txt")]), "nothing there, nothing lost");
    assert!(!yes(&[t(None, ".env")]), "ignored, and no build output");
    assert!(!yes(&[t(None, "a.txt"), t(None, ".env")]));
    std::fs::write(r.join("a.txt"), "changed").unwrap();
    assert!(!yes(&[t(None, "a.txt")]), "a change of its own");
    std::fs::write(r.join("src/new.rs"), "y").unwrap();
    assert!(!yes(&[t(None, "src")]), "an untracked file inside");
    let outside = ScratchDir::new("recover-out").unwrap();
    std::fs::write(outside.path().join("f"), "f").unwrap();
    assert!(
        !recoverable_here(outside.path(), &[t(None, "f")]),
        "no repository"
    );
}

#[test]
fn the_server_script_answers_as_the_local_check() {
    let (_s, r) = repo();
    let run = |targets: &[Target]| -> bool {
        let out = Command::new("sh")
            .arg("-c")
            .arg(recover_script(targets))
            .env("HOME", &r)
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).contains(RECOVERABLE_MARK)
    };
    for targets in [
        vec![t(None, "a.txt")],
        vec![t(None, "src")],
        vec![t(Some("src"), "lib.rs")],
        vec![t(None, "build")],
        vec![t(None, "gone.txt")],
        vec![t(None, ".env")],
        vec![t(None, "a.txt"), t(None, ".env")],
    ] {
        assert_eq!(run(&targets), recoverable_here(&r, &targets), "{targets:?}");
    }
    std::fs::write(r.join("a.txt"), "changed").unwrap();
    assert!(!run(&[t(None, "a.txt")]));
}
