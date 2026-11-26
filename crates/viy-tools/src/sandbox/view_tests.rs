use std::ffi::OsString;

use pretty_assertions::assert_eq;
use viy_testkit::scratch::ScratchDir;

use super::*;

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

/// A home with one of everything the scan looks at.
fn home() -> (ScratchDir, PathBuf) {
    let s = ScratchDir::new("view").unwrap();
    let h = s.path().join("home");
    for f in [
        ".ssh/id_ed25519",
        ".nebius/credentials.yaml",
        ".config/gh/hosts.yml",
        ".local/share/viy/sessions/a.jsonl",
        ".local/bin/tool",
        ".local/lib/python3/site-packages/pkg/secrets.json",
        ".cargo/bin/cargo",
        ".cargo/credentials.toml",
        ".cargo/registry/src/crate/README.md",
        ".config/git/config",
        ".config/git/credentials",
        ".nvm/versions/node/v22/etc/npmrc",
        ".nvm/.cache/node.tar.xz",
        ".rustup/toolchains/stable/bin/rustc",
        ".rustup/downloads/x.tar.xz",
        ".claude-alt/projects/x.jsonl",
        "Downloads/page.html",
        "work/app/.env",
        "work/app/.env.example",
        "work/app/main.py",
        "work/app/deep/er/id_rsa",
        "work/app/node_modules/pkg/.env",
        "work/app/target/debug/secrets.json",
        "work/other/.viy/state.json",
        "work/other/.rpctl/x.md",
        "mnt/share/.env",
    ] {
        write(&h.join(f), "x");
    }
    write(&h.join(".bashrc"), "export TOKEN=x\n");
    write(&h.join(".gitconfig"), "[user]\n");
    std::os::unix::fs::symlink(h.join("work/app"), h.join("linked")).unwrap();
    (s, h)
}

fn scan(h: &Path, guarded: &[PathBuf], mounts: &[PathBuf], path: &str) -> HostView {
    let path = OsString::from(path);
    HostView::scan(
        h,
        guarded,
        mounts,
        h.join(".local/state/viy/sandbox-cache/ws-0"),
        Some(&path),
        &AtomicBool::new(false),
    )
}

fn rel(h: &Path, ps: &[PathBuf]) -> Vec<String> {
    let mut out: Vec<String> = ps
        .iter()
        .map(|p| p.strip_prefix(h).unwrap().display().to_string())
        .collect();
    out.sort();
    out
}

#[test]
fn the_scan_shows_the_toolchains_and_hides_the_rest() {
    let (_s, h) = home();
    let state = h.join("xdg-state/viy");
    fs::create_dir_all(&state).unwrap();
    let bin = h.join(".cargo/bin");
    let path = format!("{}:/usr/bin:{}/elsewhere", bin.display(), h.display());
    // a file system mounted under the home is hidden, not walked; one
    // elsewhere is none of the home's business
    let mounts = [h.join("mnt/share"), PathBuf::from("/"), h.clone()];
    let v = scan(&h, &[state], &mounts, &path);
    assert_eq!(v.incomplete, None);
    assert_eq!(
        rel(&h, &v.hide_dirs),
        [
            "Downloads",
            "snap",
            "work/other/.rpctl",
            "work/other/.viy",
            "xdg-state/viy",
        ]
    );
    assert_eq!(
        rel(&h, &v.hide_files),
        ["work/app/.env", "work/app/deep/er/id_rsa"]
    );
    assert_eq!(
        rel(&h, &v.tool_secrets),
        [
            ".config/git/credentials",
            ".local/lib/python3/site-packages/pkg/secrets.json",
            ".nvm/versions/node/v22/etc/npmrc",
        ]
    );
    assert_eq!(
        rel(&h, &v.tool_hide_dirs),
        [".nvm/.cache", ".rustup/downloads", ".rustup/tmp"]
    );
    assert_eq!(
        rel(&h, &v.toolchains),
        [
            ".cargo/bin",
            ".config/git",
            ".gitconfig",
            ".local/bin",
            ".local/lib",
            ".nvm",
            ".rustup",
        ]
    );
    assert_eq!(v.path, [bin]);
    // every dot-entry but the toolchains, read now
    assert_eq!(rel(&h, &v.mount_points), ["mnt/share"]);
    let (dirs, files) = v.dot_entries(&[]);
    assert_eq!(
        rel(&h, &dirs),
        [
            ".cargo",
            ".claude-alt",
            ".config",
            ".local",
            ".nebius",
            ".ssh"
        ]
    );
    assert_eq!(rel(&h, &files), [".bashrc"]);
    write(&h.join(".aws/credentials"), "made mid-chat");
    assert!(v.dot_entries(&[]).0.contains(&h.join(".aws")));
    // a mount point is never looked at, nor listed as a dot-folder
    assert!(!v.dot_entries(&[h.join(".aws")]).0.contains(&h.join(".aws")));
    for (var, dir) in v.cache_env() {
        assert!(dir.is_dir(), "{var}");
    }
}

#[test]
fn a_walk_that_cannot_finish_says_why() {
    let (_s, h) = home();
    for i in 0..=SECRET_LIMIT {
        write(&h.join(format!("many/{i}/.env")), "x");
    }
    let v = scan(&h, &[], &[], "");
    assert_eq!(v.incomplete, Some(Incomplete::TooManySecrets));
    let (_s, h) = home();
    let v = HostView::scan(&h, &[], &[], h.join("c"), None, &AtomicBool::new(true));
    assert_eq!(v.incomplete, Some(Incomplete::Stopped));
    let gone = h.join("not-there");
    let v = HostView::scan(&gone, &[], &[], h.join("c"), None, &AtomicBool::new(false));
    assert_eq!(v.incomplete, Some(Incomplete::Unreadable));
    // before its walk, a view never offers the host view
    let base = HostView::base(&h, &[], &[], h.join("c"), None);
    assert_eq!(base.incomplete, Some(Incomplete::Stopped));
    for why in [
        Incomplete::TooManySecrets,
        Incomplete::Stopped,
        Incomplete::Unreadable,
    ] {
        assert!(!why.why().is_empty());
    }
}

#[test]
fn a_walk_of_a_wide_tree_finds_every_file() {
    let (_s, h) = home();
    for i in 0..300 {
        write(&h.join(format!("wide/{}/{}/x.pem", i % 17, i)), "x");
    }
    let v = scan(&h, &[], &[], "");
    let pems = v
        .hide_files
        .iter()
        .filter(|p| p.extension() == Some(OsStr::new("pem")))
        .count();
    assert_eq!(pems, 300);
}

#[test]
fn each_workspace_has_its_own_caches() {
    let s = ScratchDir::new("view-caches").unwrap();
    let (a, b) = (s.path().join("a/app"), s.path().join("b/app"));
    fs::create_dir_all(&a).unwrap();
    fs::create_dir_all(&b).unwrap();
    let root = s.path().join("sandbox-cache");
    let (ca, cb) = (workspace_caches(&root, &a), workspace_caches(&root, &b));
    assert_ne!(ca, cb);
    assert_eq!(ca, workspace_caches(&root, &a));
    assert!(
        ca.file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("app-")
    );
    assert_eq!(ca.parent(), Some(root.as_path()));
}

/// kb d195's budget, by hand: the scan of this machine's home, its time and
/// counts only (never a path). `VIY_SCAN_HOME=$HOME cargo test -p viy-tools
/// --lib this_homes_scan -- --ignored --nocapture`
#[test]
#[ignore = "reads this machine's home"]
fn this_homes_scan() {
    // The test harness isolates HOME; the real one comes in VIY_SCAN_HOME.
    let Some(home) = std::env::var_os("VIY_SCAN_HOME").map(PathBuf::from) else {
        eprintln!("skipped: set VIY_SCAN_HOME");
        return;
    };
    let caches = std::env::temp_dir().join(format!("viy-view-scan-{}", std::process::id()));
    let mounts: Vec<PathBuf> = crate::mounts::mount_table()
        .into_iter()
        .map(|v| v.target)
        .collect();
    for round in 0..3 {
        let v = HostView::scan(
            &home,
            &[],
            &mounts,
            caches.clone(),
            std::env::var_os("PATH").as_deref(),
            &AtomicBool::new(false),
        );
        let (dot_dirs, dot_files) = v.dot_entries(&mounts);
        eprintln!(
            "round {round}: {} ms, incomplete {:?}, {} hidden folders, {} hidden files, \
             {} dot folders, {} dot files, {} toolchain secrets, {} toolchains, {} PATH entries",
            v.scan.as_millis(),
            v.incomplete,
            v.hide_dirs.len(),
            v.hide_files.len(),
            dot_dirs.len(),
            dot_files.len(),
            v.tool_secrets.len(),
            v.toolchains.len(),
            v.path.len()
        );
    }
    let _ = fs::remove_dir_all(caches);
}
