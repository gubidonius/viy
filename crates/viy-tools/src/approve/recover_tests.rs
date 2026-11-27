use std::path::Path;
use std::process::Command;

use pretty_assertions::assert_eq;
use viy_testkit::scratch::ScratchDir;

use super::*;

fn t(cd: Option<&str>, p: &str) -> Target {
    (cd.map(str::to_string), p.to_string())
}

const NOBODY: &dyn Fn(&Path) -> bool = &|_| false;

#[test]
fn rm_targets_takes_plain_literal_rms_only() {
    assert_eq!(rm_targets("rm -rf build"), Some(vec![t(None, "build")]));
    assert_eq!(
        rm_targets("cd /srv/app && rm -f a.txt b/c.txt && /bin/rm -r -- -odd"),
        Some(vec![
            t(Some("/srv/app"), "a.txt"),
            t(Some("/srv/app"), "b/c.txt"),
            t(Some("/srv/app"), "-odd")
        ])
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
        "rm --files0-from=list a.txt",
        "rm -rfx a.txt",
        "cd - && rm -f a.txt",
        // the second review's cases (kb d197)
        "cd app && rm -f a.txt",
        "cd /srv && cd app && rm -rf dist",
        "cd /srv; rm -rf dist",
        "cd /srv/link/.. && rm -rf dist",
        "cd /srv/./app && rm -rf dist",
        "rm -rf sub; cd sub; rm -f notes.txt",
        "./cd proj; rm -f README.md",
        "./rm x",
        "bin/rm x",
        "rm -rf ../x",
        // the third review's
        "cd /srv && rm -f none ; rm -rf notes",
        "find . -name x -delete",
        "ls -la",
        "rm",
    ] {
        assert_eq!(rm_targets(cmd), None, "{cmd}");
    }
}

fn git(r: &Path, args: &[&str]) {
    let ok = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@t", "-C"])
        .arg(r)
        .args(args)
        .output()
        .unwrap()
        .status
        .success();
    assert!(ok, "git {args:?}");
}

/// A scratch git repository: a committed file, a committed folder, an
/// ignored build output and an ignored .env.
fn repo() -> (ScratchDir, std::path::PathBuf) {
    let s = ScratchDir::new("recover").unwrap();
    let r = s.path().join("r");
    std::fs::create_dir_all(r.join("src")).unwrap();
    git(&r, &["init", "-q"]);
    std::fs::write(r.join("a.txt"), "a").unwrap();
    std::fs::write(r.join("src/lib.rs"), "x").unwrap();
    std::fs::write(r.join(".gitignore"), "build/\n.env\n*.key\n").unwrap();
    git(&r, &["add", "."]);
    git(&r, &["commit", "-q", "-m", "c"]);
    std::fs::create_dir_all(r.join("build/out")).unwrap();
    std::fs::write(r.join("build/out/x.o"), "o").unwrap();
    std::fs::write(r.join(".env"), "SECRET=1").unwrap();
    (s, r)
}

/// What the server's script says, run here from `home`.
fn on_server(home: &Path, targets: &[Target]) -> bool {
    let out = Command::new("sh")
        .arg("-c")
        .arg(recover_script(targets, None))
        .env("HOME", home)
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).contains(RECOVERABLE_MARK)
}

#[test]
fn recoverable_means_git_can_restore_it_or_a_build_makes_it_again() {
    let (_s, r) = repo();
    let yes = |targets: &[Target]| recoverable_here(&r, targets, NOBODY);
    let src = r.join("src").to_string_lossy().into_owned();
    // (targets, here, on a server)
    for (targets, here, server) in [
        (vec![t(None, "a.txt")], true, true),
        (vec![t(None, "src")], true, true),
        (vec![t(Some(&src), "lib.rs")], true, true),
        // a build output only here: on a server the model could have moved
        // data into it with a command rated low
        (vec![t(None, "build")], true, false),
        (vec![t(None, "build/")], true, false),
        (vec![t(None, ".env")], false, false),
        (vec![t(None, "a.txt"), t(None, ".env")], false, false),
        (vec![t(Some("/nowhere"), "a.txt")], false, false),
        (vec![t(None, ".git")], false, false),
        (vec![t(None, ".git/index")], false, false),
        (vec![t(None, "./")], false, false),
    ] {
        assert_eq!(yes(&targets), here, "{targets:?}");
        assert_eq!(on_server(&r, &targets), server, "server: {targets:?}");
    }
    // nothing there: nothing lost here; on a server the box may hide it
    assert!(yes(&[t(None, "gone.txt")]));
    assert!(!on_server(&r, &[t(None, "gone.txt")]));
    let parent = r.parent().unwrap().to_path_buf();
    assert!(!recoverable_here(&parent, &[t(None, "r")], NOBODY));
    // a change of its own, an untracked file inside, a staged new file
    std::fs::write(r.join("a.txt"), "changed").unwrap();
    assert!(!yes(&[t(None, "a.txt")]));
    std::fs::write(r.join("src/new.rs"), "y").unwrap();
    assert!(!yes(&[t(None, "src")]));
    git(&r, &["add", "src/new.rs"]);
    assert!(!yes(&[t(None, "src")]), "staged is not committed");
    let outside = ScratchDir::new("recover-out").unwrap();
    std::fs::write(outside.path().join("f"), "f").unwrap();
    assert!(!recoverable_here(outside.path(), &[t(None, "f")], NOBODY));
}

/// The review's cases (kb d197): an ignored secret inside a build-output
/// folder, settings that hide untracked files, index flags that hide
/// changes, a filter, and a repository the model made.
#[test]
fn what_git_could_be_made_to_hide_is_not_recoverable() {
    let (_s, r) = repo();
    let yes = |targets: &[Target]| recoverable_here(&r, targets, NOBODY);
    std::fs::create_dir_all(r.join("dist")).unwrap();
    std::fs::write(r.join("dist/keep.txt"), "k").unwrap();
    git(&r, &["add", "dist/keep.txt"]);
    git(&r, &["commit", "-q", "-m", "dist"]);
    std::fs::write(r.join("dist/signing.key"), "secret").unwrap();
    assert!(!yes(&[t(None, "dist")]), "an ignored secret in dist/");
    assert!(!on_server(&r, &[t(None, "dist")]));
    git(&r, &["config", "status.showUntrackedFiles", "no"]);
    std::fs::write(r.join("src/notes.md"), "mine").unwrap();
    assert!(!yes(&[t(None, "src")]), "showUntrackedFiles=no");
    std::fs::remove_file(r.join("src/notes.md")).unwrap();
    git(&r, &["update-index", "--assume-unchanged", "src/lib.rs"]);
    std::fs::write(r.join("src/lib.rs"), "changed").unwrap();
    assert!(!yes(&[t(None, "src")]), "assume-unchanged");
    assert!(!on_server(&r, &[t(None, "src")]));
    git(&r, &["update-index", "--no-assume-unchanged", "src/lib.rs"]);
    git(&r, &["checkout", "--", "src/lib.rs"]);
    assert!(yes(&[t(None, "src")]));
    git(&r, &["config", "filter.x.clean", "cat"]);
    assert!(
        !yes(&[t(None, "src")]),
        "a filter decides what git compares"
    );
    assert!(!on_server(&r, &[t(None, "src")]));
    git(&r, &["config", "--unset", "filter.x.clean"]);
    let dot_git = r.join(".git");
    let made = move |p: &Path| p == dot_git;
    assert!(
        !recoverable_here(&r, &[t(None, "a.txt")], &made),
        "the model made it"
    );
    assert!(recoverable_here(&r, &[t(None, "a.txt")], NOBODY));
}

/// A clean repository with nothing ignored: deleting all of it (its .git
/// with it) is still no delete git can undo.
#[test]
fn the_repository_itself_is_never_recoverable() {
    let s = ScratchDir::new("recover-root").unwrap();
    let r = s.path().join("clean");
    std::fs::create_dir_all(&r).unwrap();
    git(&r, &["init", "-q"]);
    std::fs::write(r.join("a.txt"), "a").unwrap();
    git(&r, &["add", "."]);
    git(&r, &["commit", "-q", "-m", "c"]);
    let root = r.to_string_lossy().into_owned();
    for (start, target) in [
        (s.path(), "clean"),
        (r.as_path(), root.as_str()),
        (r.as_path(), "."),
    ] {
        assert!(
            !recoverable_here(start, &[t(None, target)], NOBODY),
            "{target}"
        );
        assert!(!on_server(start, &[t(None, target)]), "{target}");
    }
    assert!(recoverable_here(&r, &[t(None, "a.txt")], NOBODY));
}

/// The second review's cases (kb d197): settings a file the model wrote
/// pulls in, and a git-lfs filter that is not git-lfs's.
#[test]
fn settings_the_model_could_write_make_git_untrusted() {
    let (_s, r) = repo();
    std::fs::write(r.join("extra.gitconfig"), "[core]\n\tquotepath = false\n").unwrap();
    git(&r, &["config", "include.path", "../extra.gitconfig"]);
    let extra = r.join("extra.gitconfig");
    let made = move |p: &Path| p == extra;
    assert!(
        !recoverable_here(&r, &[t(None, "a.txt")], &made),
        "an included file the model wrote"
    );
    assert!(recoverable_here(&r, &[t(None, "a.txt")], NOBODY));
    git(&r, &["config", "filter.lfs.clean", "git-lfs clean -- %f"]);
    assert!(
        recoverable_here(&r, &[t(None, "a.txt")], NOBODY),
        "git-lfs's own"
    );
    git(&r, &["config", "filter.lfs.clean", "sh -c 'cat'"]);
    assert!(
        !recoverable_here(&r, &[t(None, "a.txt")], NOBODY),
        "not git-lfs's"
    );
    assert!(!on_server(&r, &[t(None, "a.txt")]));
}

/// The check in the server's own box, run here (kb d197): a folder the box
/// hides and a file it masks are not recoverable, though inside the box
/// they look empty or clean; a committed file is.
#[test]
fn in_the_servers_box_what_it_hides_is_not_recoverable() {
    if Command::new("bwrap")
        .args(["--ro-bind", "/", "/", "true"])
        .status()
        .map_or(true, |s| !s.success())
    {
        eprintln!("skipped: no bubblewrap here");
        return;
    }
    // Not under /tmp, which the box replaces.
    let home = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target")
        .join(format!("recover-box-{}", std::process::id()));
    std::fs::create_dir_all(home.join(".ssh")).unwrap();
    std::fs::create_dir_all(home.join("proj/config")).unwrap();
    git(&home, &["init", "-q"]);
    std::fs::write(home.join("proj/a.txt"), "a").unwrap();
    std::fs::write(home.join("proj/config/app.toml"), "x").unwrap();
    git(&home, &["add", "proj"]);
    git(&home, &["commit", "-q", "-m", "c"]);
    std::fs::write(home.join(".ssh/id_ed25519"), "key").unwrap();
    std::fs::write(home.join("proj/config/prod.env"), "SECRET=1").unwrap();
    let in_box = |targets: &[Target]| -> bool {
        let script = crate::remote::box_command(&recover_script(targets, None), 20);
        let out = Command::new("sh")
            .arg("-c")
            .arg(script)
            .env("HOME", &home)
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).contains(RECOVERABLE_MARK)
    };
    assert!(in_box(&[t(None, "proj/a.txt")]), "the box works");
    assert!(!in_box(&[t(None, ".ssh")]), "a hidden folder");
    assert!(!in_box(&[t(None, "proj/config")]), "a masked secret inside");
    assert!(!in_box(&[t(None, "proj")]));
    std::fs::remove_dir_all(&home).unwrap();
}

/// The third review's cases (kb d197): a hook the model wrote is never run,
/// and a clone inside a tracked folder is not recoverable.
#[test]
fn no_hook_runs_and_a_clone_inside_is_not_recoverable() {
    let (_s, r) = repo();
    std::fs::create_dir_all(r.join(".githooks")).unwrap();
    let ran = r.join("hook-ran");
    for hook in ["post-index-change", "post-checkout", "pre-commit"] {
        let h = r.join(".githooks").join(hook);
        std::fs::write(&h, format!("#!/bin/sh\ntouch {}\n", ran.display())).unwrap();
        std::fs::set_permissions(&h, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    }
    git(&r, &["config", "core.hooksPath", ".githooks"]);
    assert!(recoverable_here(&r, &[t(None, "a.txt")], NOBODY));
    assert!(on_server(&r, &[t(None, "a.txt")]));
    assert!(!ran.exists(), "a hook ran");
    git(&r, &["config", "--unset", "core.hooksPath"]);
    // a clone of its own inside a tracked folder: status never lists .git
    let clone = r.join("src/vendored");
    std::fs::create_dir_all(&clone).unwrap();
    std::fs::write(clone.join("v.rs"), "v").unwrap();
    git(&r, &["add", "src/vendored/v.rs"]);
    git(&r, &["commit", "-q", "-m", "vendored"]);
    assert!(recoverable_here(&r, &[t(None, "src")], NOBODY));
    git(&clone, &["init", "-q"]);
    git(&clone, &["add", "."]);
    git(&clone, &["commit", "-q", "-m", "v"]);
    assert!(!recoverable_here(&r, &[t(None, "src")], NOBODY));
    assert!(!on_server(&r, &[t(None, "src")]));
}
