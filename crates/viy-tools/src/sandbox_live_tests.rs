//! The sandbox run for real: bubblewrap, the seccomp filter, the launcher and
//! the handover (the workspace's tmp, read-only views, masking and the proxy).
//! Skipped where bwrap cannot run.

use std::io::Read as _;
use std::io::Write as _;
use std::net::TcpListener;
use std::os::fd::AsRawFd;
use std::os::fd::FromRawFd;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;
use std::time::Duration;
use std::time::Instant;

use pretty_assertions::assert_eq;
use viy_testkit::scratch::ScratchDir;

use super::*;

struct Box_ {
    _scratch: ScratchDir,
    ws: PathBuf,
    tmp: PathBuf,
    host: Host,
}

/// A workspace and a chat /tmp, or `None` (with the reason printed) where
/// bwrap cannot run.
async fn sandbox() -> Option<Box_> {
    let scratch = ScratchDir::new("sandbox").unwrap();
    let ws = scratch.path().join("ws");
    let tmp = scratch.path().join("tmp");
    let home = scratch.path().join("home");
    for d in [&ws, &tmp, &home] {
        fs::create_dir_all(d).unwrap();
    }
    let host = Host {
        home,
        user: "tester".into(),
        lang: "C.UTF-8".into(),
        clients: Vec::new(),
        view: None,
    };
    if let Err(why) = available(&host).await {
        eprintln!("skipped: {why}");
        return None;
    }
    Some(Box_ {
        _scratch: scratch,
        ws,
        tmp,
        host,
    })
}

impl Box_ {
    fn jail(&self) -> Jail<'_> {
        Jail {
            tmp_dir: Some(&self.tmp),
            ..Jail::new(&self.ws, &self.ws)
        }
    }

    async fn sh_in(&self, jail: &Jail<'_>, script: &str, proxy: Option<Arc<dyn Egress>>) -> Ran {
        run(
            &self.host,
            jail,
            &["bash".into(), "-c".into(), script.into()],
            Duration::from_secs(30),
            proxy,
        )
        .await
        .unwrap()
    }

    async fn sh(&self, script: &str) -> Ran {
        self.sh_in(&self.jail(), script, None).await
    }
}

#[tokio::test]
async fn tmp_persists_between_commands_of_a_chat() {
    let Some(b) = sandbox().await else { return };
    b.sh("echo kept > /tmp/f").await;
    assert_eq!(b.sh("cat /tmp/f").await.stdout.trim(), "kept");
    let without = b.sh_in(&Jail::new(&b.ws, &b.ws), "cat /tmp/f", None).await;
    assert_ne!(without.exit_code, Some(0));
}

#[tokio::test]
async fn a_readonly_sandbox_really_cannot_write() {
    let Some(b) = sandbox().await else { return };
    let jail = Jail {
        readonly: true,
        ..b.jail()
    };
    let r = b.sh_in(&jail, "echo x > f && echo wrote", None).await;
    assert_ne!(r.exit_code, Some(0));
    assert!(!b.ws.join("f").exists());
}

#[tokio::test]
async fn base64_of_a_secret_file_yields_nothing() {
    let Some(b) = sandbox().await else { return };
    fs::write(
        b.ws.join("secrets.json"),
        r#"{"api_key":"LEAKME-1234567890"}"#,
    )
    .unwrap();
    fs::write(b.ws.join("id_rsa"), "PRIVATEKEYBYTES-LEAKME\n").unwrap();
    let r = b.sh("base64 -w0 secrets.json; cat id_rsa").await;
    assert!(!r.stdout.contains("LEAKME"));
    assert_eq!(r.stdout.trim(), "");
}

#[tokio::test]
async fn protected_paths_are_read_only_and_the_rest_writable() {
    let Some(b) = sandbox().await else { return };
    fs::create_dir_all(b.ws.join(".git/hooks")).unwrap();
    fs::create_dir_all(b.ws.join(".viy")).unwrap();
    fs::write(b.ws.join("Makefile"), "all:\n").unwrap();
    let r = b
        .sh("touch .git/hooks/pre-commit; touch .viy/config; echo x >> Makefile; touch ok; ls -A ~; ls /run 2>&1")
        .await;
    assert!(b.ws.join("ok").exists(), "{r:?}");
    assert!(!b.ws.join(".git/hooks/pre-commit").exists());
    assert!(!b.ws.join(".viy/config").exists());
    assert_eq!(fs::read_to_string(b.ws.join("Makefile")).unwrap(), "all:\n");
    assert_eq!(
        r.stderr.matches("Read-only file system").count(),
        3,
        "{r:?}"
    );
    assert!(
        r.stdout.contains("No such file or directory"),
        "no /run: {r:?}"
    );
}

/// kb d149: nothing sandboxed can type into viy's input box, where a `!`
/// would run outside the sandbox: it has no terminal (a session of its
/// own, stdin from /dev/null), so no TIOCSTI and no /dev/tty; the
/// sockets a terminal multiplexer or a desktop listens on are refused by
/// the test below.
#[tokio::test]
async fn a_sandboxed_command_has_no_terminal_to_type_into() {
    let Some(b) = sandbox().await else { return };
    let r = b
        .sh("tty; python3 -c \"open('/dev/tty', 'w')\" && echo opened")
        .await;
    assert!(r.stdout.contains("not a tty"), "{r:?}");
    assert!(!r.stdout.contains("opened"), "{r:?}");
    assert!(r.stderr.contains("No such device or address"), "{r:?}");
}

#[tokio::test]
async fn unix_and_vsock_sockets_and_user_namespaces_are_refused() {
    let Some(b) = sandbox().await else { return };
    for (family, refused) in [("AF_UNIX", true), ("AF_VSOCK", true), ("AF_INET", false)] {
        let r = b
            .sh(&format!(
                "python3 -c 'import socket; socket.socket(socket.{family})' && echo made"
            ))
            .await;
        assert_eq!(
            r.stderr.contains("Address family not supported"),
            refused,
            "{family}: {r:?}"
        );
        assert_eq!(r.stdout.contains("made"), !refused, "{family}: {r:?}");
    }
    let r = b.sh("unshare -U true && echo nested").await;
    assert!(!r.stdout.contains("nested"), "{r:?}");
    let r = b
        .sh("python3 -c 'import socket; a, b = socket.socketpair(); print(\"pair\")'")
        .await;
    assert_eq!(r.stdout.trim(), "pair", "socketpair stays allowed: {r:?}");
}

/// A descriptor of `path` without CLOEXEC, as a careless parent leaves one.
fn leaked(path: &Path) -> std::os::fd::OwnedFd {
    let file = fs::File::open(path).unwrap();
    // SAFETY: dup of a valid descriptor; dup clears CLOEXEC on the copy.
    let fd = unsafe { libc::dup(file.as_raw_fd()) };
    assert!(fd > 2);
    // SAFETY: a fresh descriptor this test owns.
    unsafe { std::os::fd::OwnedFd::from_raw_fd(fd) }
}

#[tokio::test]
async fn a_descriptor_leaked_in_the_parent_stays_out() {
    let Some(b) = sandbox().await else { return };
    fs::write(b.ws.join("marker"), "x").unwrap();
    let stray = leaked(&b.ws.join("marker"));
    let r = b
        .sh("for f in /proc/$$/fd/*; do echo \"${f##*/} $(readlink $f)\"; done")
        .await;
    assert!(!r.stdout.contains("marker"), "{}", r.stdout);
    let fds: Vec<&str> = r
        .stdout
        .lines()
        .map(|l| l.split(' ').next().unwrap())
        .collect();
    // 0-2 and the folder the glob reads.
    assert_eq!(fds.len(), 4, "{}", r.stdout);
    assert!(!fds.contains(&stray.as_raw_fd().to_string().as_str()));
}

#[tokio::test]
async fn host_loopback_is_unreachable_without_the_host_network() {
    let Some(b) = sandbox().await else { return };
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    server.set_nonblocking(true).unwrap();
    let port = server.local_addr().unwrap().port();
    let r = b
        .sh(&format!(
            "curl -s -m 3 http://127.0.0.1:{port}/a; echo direct=$?"
        ))
        .await;
    assert_eq!(r.stdout.trim(), "direct=7", "{r:?}");
    assert!(server.accept().is_err(), "nothing reached the host");
    // SANDBOX_NET=host, the escape hatch (netaccess kb f025).
    let jail = Jail {
        net: Net::Host,
        ..b.jail()
    };
    let reply = std::thread::spawn(move || {
        server.set_nonblocking(false).unwrap();
        let (mut c, _) = server.accept().unwrap();
        let mut buf = [0u8; 512];
        let _ = c.read(&mut buf).unwrap();
        c.write_all(b"HTTP/1.0 200 OK\r\nContent-Length: 11\r\n\r\nhost secret")
            .unwrap();
    });
    let r = b
        .sh_in(
            &jail,
            &format!("curl -s -m 5 http://127.0.0.1:{port}/e"),
            None,
        )
        .await;
    reply.join().unwrap();
    assert_eq!(r.stdout, "host secret");
}

#[tokio::test]
async fn background_processes_die_with_the_command() {
    let Some(b) = sandbox().await else { return };
    let r = b
        .sh("(sleep 1; touch /tmp/late) >/dev/null 2>&1 & echo started")
        .await;
    assert_eq!(r.stdout.trim(), "started");
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert!(!b.tmp.join("late").exists());
}

#[tokio::test]
async fn a_timeout_ends_the_sandbox() {
    let Some(b) = sandbox().await else { return };
    let t0 = Instant::now();
    let r = run(
        &b.host,
        &b.jail(),
        &["sleep".into(), "30".into()],
        Duration::from_millis(500),
        None,
    )
    .await
    .unwrap();
    assert!(r.timed_out);
    assert_eq!(r.exit_code, None);
    assert!(t0.elapsed() < Duration::from_secs(10));
}

// ------------------------------------------------------------- proxied

/// A stand-in for the egress proxy (WP 4.8): answers every connection
/// with "ok", and counts them.
#[derive(Default)]
struct StandIn {
    served: Mutex<Option<TcpListener>>,
    stop: Arc<AtomicBool>,
    connections: Arc<AtomicUsize>,
    closed: AtomicBool,
}

impl Egress for StandIn {
    fn serve(&self, listener: TcpListener) {
        listener.set_nonblocking(true).unwrap();
        let mine = listener.try_clone().unwrap();
        *self.served.lock().unwrap() = Some(listener);
        let (stop, count) = (Arc::clone(&self.stop), Arc::clone(&self.connections));
        std::thread::spawn(move || {
            while !stop.load(Ordering::SeqCst) {
                match mine.accept() {
                    Ok((mut c, _)) => {
                        count.fetch_add(1, Ordering::SeqCst);
                        let _ = c.write_all(b"ok\n");
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(10)),
                }
            }
        });
    }

    fn close(&self) {
        self.stop.store(true, Ordering::SeqCst);
        self.served.lock().unwrap().take();
        self.closed.store(true, Ordering::SeqCst);
    }
}

fn proxied<'a>(b: &'a Box_) -> Jail<'a> {
    Jail {
        net: Net::Proxy,
        ..b.jail()
    }
}

#[tokio::test]
async fn the_proxy_port_is_handed_over_and_served() {
    let Some(b) = sandbox().await else { return };
    let proxy = Arc::new(StandIn::default());
    let r = b
        .sh_in(
            &proxied(&b),
            "python3 -c \"import socket; s = socket.create_connection(('127.0.0.1', 3128)); \
             print(s.recv(3).decode().strip())\"; printenv HTTPS_PROXY",
            Some(proxy.clone()),
        )
        .await;
    assert_eq!(r.net_error, None, "{r:?}");
    assert_eq!(
        r.stdout.split_whitespace().collect::<Vec<_>>(),
        ["ok", PROXY_URL],
        "{r:?}"
    );
    assert_eq!(proxy.connections.load(Ordering::SeqCst), 1);
    assert!(
        proxy.closed.load(Ordering::SeqCst),
        "closed when the command ended"
    );
}

#[tokio::test]
async fn a_proxied_command_holds_no_descriptor_of_the_pair() {
    let Some(b) = sandbox().await else { return };
    let r = b
        .sh_in(
            &proxied(&b),
            "for f in /proc/$$/fd/* /proc/self/fd/*; do echo \"$f $(readlink $f)\"; done",
            Some(Arc::new(StandIn::default())),
        )
        .await;
    assert_eq!(r.exit_code, Some(0), "{r:?}");
    assert!(!r.stdout.contains("socket:"), "{}", r.stdout);
    assert!(r.stdout.contains("/proc/self/fd/0"));
}

#[tokio::test]
async fn unix_sockets_stay_refused_with_the_proxy() {
    let Some(b) = sandbox().await else { return };
    let r = b
        .sh_in(
            &proxied(&b),
            "python3 -c 'import socket; socket.socket(socket.AF_UNIX)'",
            Some(Arc::new(StandIn::default())),
        )
        .await;
    assert_ne!(r.exit_code, Some(0));
    assert!(r.stderr.contains("Address family not supported"), "{r:?}");
}

#[tokio::test]
async fn direct_addresses_and_dns_fail_with_the_proxy() {
    let Some(b) = sandbox().await else { return };
    let r = b
        .sh_in(
            &proxied(&b),
            "curl -sS --noproxy '*' -m 3 http://1.1.1.1/; echo rc=$?; \
             getent hosts pypi.org; echo dns=$?",
            Some(Arc::new(StandIn::default())),
        )
        .await;
    assert!(r.stdout.contains("rc=7"), "{r:?}");
    assert!(r.stdout.contains("dns=2"), "{r:?}");
}

#[tokio::test]
async fn a_background_process_cannot_use_the_proxy_afterwards() {
    let Some(b) = sandbox().await else { return };
    let proxy = Arc::new(StandIn::default());
    let r = b
        .sh_in(
            &proxied(&b),
            "(sleep 1; python3 -c \"import socket; socket.create_connection(('127.0.0.1', 3128))\" \
             && touch /tmp/late) >/dev/null 2>&1 & echo started",
            Some(proxy.clone()),
        )
        .await;
    assert_eq!(r.stdout.trim(), "started");
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert!(!b.tmp.join("late").exists());
    assert_eq!(proxy.connections.load(Ordering::SeqCst), 0);
    assert!(
        proxy.served.lock().unwrap().is_none(),
        "the listener is closed"
    );
}

// A launcher that fails runs nothing (netaccess kb f027).
#[tokio::test]
async fn a_launcher_that_fails_runs_nothing() {
    let Some(b) = sandbox().await else { return };
    let launchers: [(&str, Launcher<'_>); 3] = [
        (
            "missing",
            Launcher {
                argv: &["python3-not-installed"],
                code: launch::LAUNCHER,
            },
        ),
        (
            "exits",
            Launcher {
                argv: &launch::LAUNCHER_ARGV,
                code: "import sys; sys.exit(3)",
            },
        ),
        (
            "wrong socket",
            Launcher {
                argv: &launch::LAUNCHER_ARGV,
                code: "import socket, sys; p = socket.socket(fileno=int(sys.argv[1])); \
                       s = socket.socket(); socket.send_fds(p, [b'L'], [s.fileno()]); \
                       p.recv(1)",
            },
        ),
    ];
    for (name, launcher) in launchers {
        let proxy = Arc::new(StandIn::default());
        let r = run_with(
            &b.host,
            &proxied(&b),
            &["touch".into(), "ran".into()],
            Duration::from_secs(30),
            Some(proxy.clone()),
            launcher,
        )
        .await
        .unwrap();
        let why = r.net_error.clone().unwrap_or_default();
        assert!(why.contains("did not run"), "{name}: {r:?}");
        assert!(why.contains("no fallback"), "{name}: {r:?}");
        assert_eq!(r.exit_code, None, "{name}");
        assert!(!b.ws.join("ran").exists(), "{name}");
        assert!(proxy.closed.load(Ordering::SeqCst), "{name}");
    }
}

#[tokio::test]
async fn a_proxied_jail_without_a_proxy_is_refused() {
    let Some(b) = sandbox().await else { return };
    let e = run(
        &b.host,
        &proxied(&b),
        &["true".into()],
        Duration::from_secs(5),
        None,
    )
    .await
    .unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::InvalidInput);
}

#[tokio::test]
async fn sigpipe_is_back_to_default_after_the_launcher() {
    let Some(b) = sandbox().await else { return };
    let r = b
        .sh_in(
            &proxied(&b),
            "yes | head -1; echo \"${PIPESTATUS[0]}\"",
            Some(Arc::new(StandIn::default())),
        )
        .await;
    assert_eq!(
        r.stdout.split_whitespace().collect::<Vec<_>>(),
        ["y", "141"],
        "{r:?}"
    );
}

#[test]
fn the_chat_tmp_is_made_once_and_removed() {
    let scratch = ScratchDir::new("chat-tmp").unwrap();
    let root = scratch.path().join("sandbox-tmp");
    fs::create_dir_all(root.join("old")).unwrap();
    // A day and a bit old: what a crashed chat left.
    let old = std::time::SystemTime::now() - Duration::from_secs(90000);
    fs::File::open(root.join("old"))
        .unwrap()
        .set_modified(old)
        .unwrap();
    fs::create_dir_all(root.join("recent")).unwrap();
    let mut tmp = ChatTmp::new(root.clone());
    let dir = tmp.path().unwrap().to_path_buf();
    assert_eq!(tmp.path().unwrap(), dir, "made once");
    assert!(dir.is_dir());
    let name = dir.file_name().unwrap().to_string_lossy().into_owned();
    assert!(
        name.starts_with(&format!("{}-", std::process::id())),
        "{name}"
    );
    use std::os::unix::fs::PermissionsExt as _;
    assert_eq!(
        fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert!(!root.join("old").exists());
    assert!(root.join("recent").exists());
    drop(tmp);
    assert!(!dir.exists());
}

// At the sandbox's level: a read-only drive is readable but its env file is not
// and nothing can be written; a rw one takes writes, and a .git a command makes
// there is found and moved out.
#[tokio::test]
async fn sandboxed_commands_see_the_mount() {
    let Some(b) = sandbox().await else { return };
    let drive = b._scratch.path().join("drive");
    fs::create_dir_all(drive.join("docs")).unwrap();
    fs::write(drive.join("docs/a.txt"), "hello from the drive\n").unwrap();
    fs::write(drive.join(".env"), "KEY=secret\n").unwrap();
    let stop = AtomicBool::new(false);
    let ro = [mounts::scan(&drive, false, &stop).unwrap()];
    let d = drive.display();
    let jail = Jail {
        mounts: &ro,
        ..b.jail()
    };
    let r = b
        .sh_in(
            &jail,
            &format!("cat {d}/docs/a.txt; cat {d}/.env; touch {d}/x"),
            None,
        )
        .await;
    assert!(r.stdout.contains("hello from the drive"), "{r:?}");
    assert!(!r.stdout.contains("secret"), "{r:?}");
    assert!(r.stderr.contains("Read-only file system"), "{r:?}");
    assert!(!drive.join("x").exists());
    let rw = [mounts::scan(&drive, true, &stop).unwrap()];
    let jail = Jail {
        mounts: &rw,
        ..b.jail()
    };
    let before = crate::quarantine::autorun_snapshot(&drive);
    let r = b
        .sh_in(&jail, &format!("touch {d}/x && mkdir {d}/docs/.git"), None)
        .await;
    assert_eq!(r.exit_code, Some(0), "{r:?}");
    assert!(drive.join("x").exists());
    let new = crate::quarantine::autorun_new(&before, &crate::quarantine::autorun_snapshot(&drive));
    assert_eq!(new, [drive.join("docs/.git")]);
    let dest = b._scratch.path().join("quarantine/20260722-000000");
    let (moved, failed) = crate::quarantine::quarantine(&new, &drive, &dest);
    assert!(failed.is_none());
    assert_eq!(moved, [("docs/.git".to_string(), dest.join("docs/.git"))]);
    assert!(!drive.join("docs/.git").exists());
}

// Ctrl-C (the run's future dropped) still closes the proxy.
#[tokio::test]
async fn a_cancelled_proxied_run_still_closes_the_proxy() {
    let Some(b) = sandbox().await else { return };
    let proxy = Arc::new(StandIn::default());
    let jail = proxied(&b);
    let argv: [OsString; 3] = ["bash".into(), "-c".into(), "sleep 20; touch late".into()];
    let cut = tokio::time::timeout(
        Duration::from_millis(1500),
        run(
            &b.host,
            &jail,
            &argv,
            Duration::from_secs(30),
            Some(proxy.clone()),
        ),
    )
    .await;
    assert!(cut.is_err(), "still running when dropped");
    assert!(proxy.closed.load(Ordering::SeqCst));
    assert!(proxy.served.lock().unwrap().is_none());
    assert!(!b.ws.join("late").exists());
}

// Linked .git folders (flags F52).

#[tokio::test]
async fn a_linked_git_replaced_by_a_real_one_is_new() {
    use crate::quarantine::{autorun_new, autorun_snapshot, autorun_snapshot_after};
    let Some(b) = sandbox().await else { return };
    let real = b._scratch.path().join("real.git");
    fs::create_dir_all(&real).unwrap();
    std::os::unix::fs::symlink(&real, b.ws.join(".git")).unwrap();
    let before = autorun_snapshot(&b.ws);
    let r = b
        .sh("rm .git && mkdir -p .git/hooks && echo x > .git/hooks/pre-commit")
        .await;
    assert_eq!(r.exit_code, Some(0), "{r:?}");
    assert_eq!(
        autorun_new(&before, &autorun_snapshot_after(&b.ws, &before)),
        [b.ws.join(".git")]
    );
    assert_eq!(autorun_new(&before, &before), Vec::<PathBuf>::new());
}

#[test]
fn a_link_pointed_elsewhere_is_new() {
    use crate::quarantine::{autorun_new, autorun_snapshot, autorun_snapshot_after};
    let scratch = ScratchDir::new("autorun-link").unwrap();
    let ws = scratch.path().join("ws");
    fs::create_dir_all(&ws).unwrap();
    std::os::unix::fs::symlink(scratch.path().join("a"), ws.join(".vscode")).unwrap();
    let before = autorun_snapshot(&ws);
    fs::remove_file(ws.join(".vscode")).unwrap();
    std::os::unix::fs::symlink(scratch.path().join("b"), ws.join(".vscode")).unwrap();
    assert_eq!(
        autorun_new(&before, &autorun_snapshot_after(&ws, &before)),
        [ws.join(".vscode")]
    );
}

#[tokio::test]
async fn a_dangling_link_whose_target_appears_is_new() {
    use crate::quarantine::{autorun_new, autorun_snapshot, autorun_snapshot_after};
    let Some(b) = sandbox().await else { return };
    std::os::unix::fs::symlink(b.ws.join("later"), b.ws.join(".git")).unwrap();
    fs::create_dir_all(b.ws.join("sub")).unwrap();
    std::os::unix::fs::symlink(b._scratch.path().join("nowhere"), b.ws.join("sub/.idea")).unwrap();
    let before = autorun_snapshot(&b.ws);
    let r = b
        .sh("mkdir -p later/hooks && echo x > later/hooks/pre-commit")
        .await;
    assert_eq!(
        r.exit_code,
        Some(0),
        "a broken nested link stops nothing: {r:?}"
    );
    assert_eq!(
        autorun_new(&before, &autorun_snapshot_after(&b.ws, &before)),
        [b.ws.join(".git")]
    );
}

#[tokio::test]
async fn a_gitdir_target_in_the_workspace_is_read_only() {
    let Some(b) = sandbox().await else { return };
    fs::create_dir_all(b.ws.join("real.git/hooks")).unwrap();
    fs::write(b.ws.join(".git"), "gitdir: real.git\n").unwrap();
    fs::create_dir_all(b.ws.join("sub")).unwrap();
    fs::write(b.ws.join("sub/.git"), "gitdir: ../real.git\n").unwrap();
    let a = bwrap_argv(&b.host, &b.jail(), 3);
    let w: Vec<Vec<OsString>> = a.windows(3).map(<[OsString]>::to_vec).collect();
    for p in [b.ws.join("real.git"), b.ws.join("sub/.git")] {
        let p = p.into_os_string();
        assert!(w.contains(&vec!["--ro-bind".into(), p.clone(), p]));
    }
    let r = b
        .sh("echo x > real.git/hooks/pre-commit; echo y > sub/.git")
        .await;
    assert!(!b.ws.join("real.git/hooks/pre-commit").exists());
    assert_eq!(
        fs::read_to_string(b.ws.join("sub/.git")).unwrap(),
        "gitdir: ../real.git\n"
    );
    assert_eq!(
        r.stderr.matches("Read-only file system").count(),
        2,
        "{r:?}"
    );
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

#[tokio::test]
async fn nested_repositories_hooks_are_read_only() {
    use crate::quarantine::{autorun_new, autorun_snapshot, autorun_snapshot_after};
    let Some(b) = sandbox().await else { return };
    let ws = fs::canonicalize(&b.ws).unwrap();
    for repo in ["code", "sub", "bare-hooks"] {
        fs::create_dir_all(ws.join(repo)).unwrap();
        git_in(&ws.join(repo), &["init", "-q"]);
    }
    // As viy's own checkout: the clone's hooks in the folder around it.
    let shared = ws.join("hooks").display().to_string();
    git_in(&ws.join("code"), &["config", "core.hooksPath", &shared]);
    git_in(&ws.join("sub"), &["config", "core.hooksPath", ".githooks"]);
    git_in(&ws.join("bare-hooks"), &["config", "core.hooksPath", "h"]);
    for d in ["hooks", "sub/.githooks", "src"] {
        fs::create_dir_all(ws.join(d)).unwrap();
        fs::write(ws.join(d).join("pre-commit"), "user\n").unwrap();
    }
    fs::create_dir_all(ws.join("dist/x")).unwrap();
    git_in(&ws.join("dist/x"), &["init", "-q"]);
    let before = autorun_snapshot(&ws);
    let r = b
        .sh(
            "for f in hooks sub/.githooks src; do echo model > $f/pre-commit; done
             mkdir bare-hooks/h && echo model > bare-hooks/h/pre-commit
             mkdir new && cd new && git init -q && git config core.hooksPath ../src
             git -C ../dist/x config core.hooksPath ../../src
             mkdir ../pipe && cd ../pipe && git init -q && rm .git/config && mkfifo .git/config",
        )
        .await;
    assert_eq!(r.exit_code, Some(0), "{r:?}");
    assert_eq!(
        r.stderr.matches("Read-only file system").count(),
        2,
        "{r:?}"
    );
    let started = Instant::now();
    let after = autorun_snapshot_after(&ws, &before);
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "git read the FIFO"
    );
    let text = |p: &str| fs::read_to_string(ws.join(p)).unwrap();
    assert!(text("dist/x/.git/config").contains("../../src"));
    assert_eq!(text("hooks/pre-commit"), "user\n");
    assert_eq!(text("sub/.githooks/pre-commit"), "user\n");
    assert_eq!(text("src/pre-commit"), "model\n");
    // A hooks folder the command made for a repository of the user's is moved
    // out; the user's src, which only configs the command wrote name, is not.
    assert_eq!(
        autorun_new(&before, &after),
        ["bare-hooks/h", "new/.git", "pipe/.git"].map(|p| ws.join(p))
    );
}

#[tokio::test]
async fn a_workspace_in_a_hooks_folder_is_read_only() {
    let Some(b) = sandbox().await else { return };
    let repo = fs::canonicalize(b._scratch.path()).unwrap();
    git_in(&repo, &["init", "-q"]);
    git_in(&repo, &["config", "core.hooksPath", "ws"]);
    let r = b.sh("echo x > pre-commit").await;
    assert_eq!(
        r.stderr.matches("Read-only file system").count(),
        1,
        "{r:?}"
    );
    // Nothing would be left to work in.
    git_in(&repo, &["config", "core.hooksPath", "."]);
    let r = b.sh("echo x > a").await;
    assert_eq!(r.exit_code, Some(0), "{r:?}");
}

#[test]
fn gitdir_targets_outside_or_odd_are_not_bound() {
    let scratch = ScratchDir::new("gitdir").unwrap();
    let ws = scratch.path().join("ws");
    fs::create_dir_all(&ws).unwrap();
    let git = ws.join(".git");
    for text in [
        "gitdir: /nonexistent/x\n",
        "not a gitdir line\n",
        "",
        "gitdir:\n",
    ] {
        fs::write(&git, text).unwrap();
        assert!(
            crate::guard::gitdir_target(&git).is_none_or(|t| !t.exists()),
            "{text:?}"
        );
    }
    let outside = scratch.path().join("outside.git");
    fs::create_dir_all(&outside).unwrap();
    fs::write(&git, format!("gitdir: {}\n", outside.display())).unwrap();
    let host = Host {
        home: scratch.path().join("home"),
        user: "tester".into(),
        lang: "C.UTF-8".into(),
        clients: Vec::new(),
        view: None,
    };
    let a = bwrap_argv(&host, &Jail::new(&ws, &ws), 3);
    assert!(!a.contains(&outside.into_os_string()));
    fs::remove_file(&git).unwrap();
    let made = std::process::Command::new("mkfifo")
        .arg(&git)
        .status()
        .unwrap();
    assert!(made.success());
    assert_eq!(
        crate::guard::gitdir_target(&git),
        None,
        "a FIFO is not read: no hang"
    );
}

#[tokio::test]
async fn a_broken_egg_info_link_does_not_stop_commands() {
    let Some(b) = sandbox().await else { return };
    let gone = b._scratch.path().join("gone");
    std::os::unix::fs::symlink(&gone, b.ws.join("x.egg-info")).unwrap();
    fs::create_dir_all(b.ws.join("y.egg-info")).unwrap();
    let a = bwrap_argv(&b.host, &b.jail(), 3);
    assert!(!a.contains(&gone.into_os_string()));
    assert!(a.contains(&b.ws.join("y.egg-info").into_os_string()));
    assert_eq!(b.sh("true").await.exit_code, Some(0));
}

// ------------------------------------------------- with the egress proxy

use crate::egress::Limits;
use crate::egress::Policy;
use crate::egress::Proxy;
use crate::egress::TcpConnector;
use crate::egress::fakes::FakeResolver;
use crate::egress::fakes::PUBLIC;
use crate::egress::fakes::ToUpstream;
use crate::egress::fakes::Upstream;
use crate::egress::fakes::ip;

/// A proxy for `cmd` whose every upstream is a local [`Upstream`].
fn faked(cmd: &str, up: &Upstream) -> Proxy {
    Proxy::with(
        Policy::new(cmd, [], ""),
        Arc::new(FakeResolver {
            resolved: Arc::default(),
            answers: Box::new(|_| Ok(vec![ip(PUBLIC)])),
        }),
        Arc::new(ToUpstream {
            port: up.port,
            connected: Arc::default(),
        }),
        Limits::default(),
    )
}

#[tokio::test]
async fn curl_through_the_proxy_reaches_upstream() {
    let Some(b) = sandbox().await else { return };
    let cmd = "curl -sS http://example.com/plain; echo; curl -sS -p http://example.com/tunnel; \
               echo; printenv HTTPS_PROXY";
    let up = Upstream::start();
    let proxy = faked(cmd, &up);
    let r = b
        .sh_in(&proxied(&b), cmd, Some(Arc::new(proxy.clone())))
        .await;
    assert_eq!(
        r.stdout.split_whitespace().collect::<Vec<_>>(),
        ["ok", "ok", PROXY_URL],
        "{r:?}"
    );
    let paths: Vec<String> = up
        .heads()
        .iter()
        .map(|h| h.split(' ').nth(1).unwrap_or_default().to_string())
        .collect();
    assert_eq!(paths, ["/plain", "/tunnel"]);
    assert_eq!(
        proxy.report()["reached"],
        serde_json::json!([{"host": "example.com", "connections": 2}])
    );
}

// Host loopback is unreachable directly and through the proxy (netaccess kb
// f024), through the proxy: the real connector, so only the policy stands
// between the command and the host's server. rebind.example.com "resolves" to
// 127.0.0.1.
#[tokio::test]
async fn host_loopback_is_unreachable_through_the_proxy() {
    let Some(b) = sandbox().await else { return };
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    server.set_nonblocking(true).unwrap();
    let port = server.local_addr().unwrap().port();
    let code = "curl -s -o /dev/null -w '%{http_code}\\n'";
    let cmd = format!(
        "{code} http://127.0.0.1:{port}/a; {code} http://localhost:{port}/b; \
         {code} http://rebind.example.com:{port}/c; \
         curl -s --noproxy '*' -m 3 http://127.0.0.1:{port}/d; echo direct=$?"
    );
    let proxy = Proxy::with(
        Policy::new(&cmd, [], ""),
        Arc::new(FakeResolver {
            resolved: Arc::default(),
            answers: Box::new(|_| Ok(vec![ip("127.0.0.1")])),
        }),
        Arc::new(TcpConnector),
        Limits::default(),
    );
    let r = b
        .sh_in(&proxied(&b), &cmd, Some(Arc::new(proxy.clone())))
        .await;
    assert_eq!(
        r.stdout.split_whitespace().collect::<Vec<_>>(),
        ["403", "403", "403", "direct=7"],
        "{r:?}"
    );
    assert!(server.accept().is_err(), "nothing reached the host");
    assert_eq!(proxy.report()["reached"], serde_json::json!([]));
}

#[tokio::test]
async fn a_background_curl_cannot_use_the_proxy_afterwards() {
    let Some(b) = sandbox().await else { return };
    let cmd =
        "(sleep 1; curl -s http://example.com/late > /tmp/late) >/dev/null 2>&1 & echo started";
    let up = Upstream::start();
    let proxy = faked(cmd, &up);
    let r = b
        .sh_in(&proxied(&b), cmd, Some(Arc::new(proxy.clone())))
        .await;
    assert_eq!(r.stdout.trim(), "started");
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert!(!b.tmp.join("late").exists());
    assert!(up.heads().is_empty());
    assert!(proxy.listener_closed(), "the listener is closed");
}

// ------------------------------------------------- the views (kb d195)

/// A sandbox whose scratch home has a toolchain, a key, a credential, an
/// env file and another project's chat folder (synthetic), scanned; and a
/// file outside both the workspace and the home.
/// The host view puts the chat's /tmp over the host's, so the home and
/// the outside file live under the repository's target folder.
struct OutsideTmp(PathBuf);

impl Drop for OutsideTmp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

async fn viewed() -> Option<(Box_, PathBuf, PathBuf, OutsideTmp)> {
    use std::os::unix::fs::PermissionsExt as _;
    static N: AtomicUsize = AtomicUsize::new(0);
    let mut b = sandbox().await?;
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
        "../../target/live-view-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    let root = OutsideTmp(root);
    let home = root.0.join("home");
    b.host.home = home.clone();
    let root_dir = root.0.clone();
    let put = |p: &Path, text: &str| {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, text).unwrap();
    };
    let tool = home.join(".cargo/bin/faketool");
    put(&tool, "#!/bin/sh\necho tool-ok\n");
    fs::set_permissions(&tool, fs::Permissions::from_mode(0o755)).unwrap();
    put(&home.join(".ssh/id_ed25519"), "PRIVATE KEY");
    put(&home.join(".cargo/credentials.toml"), "token = \"SECRET\"");
    put(&home.join("proj/.env"), "API_KEY=SECRET");
    put(&home.join("proj").join(".viy").join("state.json"), "{}");
    put(&home.join("proj/notes.txt"), "plain notes");
    let outside = root_dir.join("outside/readme.txt");
    put(&outside, "outside text");
    let caches = root_dir.join("state/sandbox-cache");
    let path = std::ffi::OsString::from(format!("{}:/usr/bin", home.join(".cargo/bin").display()));
    let v = HostView::scan(
        &home,
        &[],
        &[],
        caches.clone(),
        Some(path.as_os_str()),
        &AtomicBool::new(false),
    );
    b.host.view = Some(Arc::new(v));
    Some((b, outside, caches, root))
}

impl Box_ {
    fn viewed_jail(&self, view: View) -> Jail<'_> {
        Jail {
            view,
            ..self.jail()
        }
    }
}

#[tokio::test]
async fn the_host_view_reads_the_machine_and_hides_private_places() {
    let Some((b, outside, caches, _root)) = viewed().await else {
        return;
    };
    // Made after the scan, under a dot-folder no list names.
    let late = b.host.home.join(".nebius/credentials.yaml");
    fs::create_dir_all(late.parent().unwrap()).unwrap();
    fs::write(&late, "late: SECRET").unwrap();
    let jail = b.viewed_jail(View::Host);
    let r = b
        .sh_in(
            &jail,
            "echo \"late:[$(cat ~/.nebius/credentials.yaml 2>/dev/null)] log:[$(ls -A /var/log)]\"",
            None,
        )
        .await;
    assert_eq!(r.stdout, "late:[] log:[]\n", "{r:?}");
    let script = format!(
        "cat {}; echo; cat ~/proj/notes.txt; echo; \
         echo \"ssh:[$(ls -A ~/.ssh)] env:[$(cat ~/proj/.env)] \
         cred:[$(cat ~/.cargo/credentials.toml)] chats:[$(ls -A ~/proj/.viy)] run:[$(ls -A /run)]\"; \
         faketool; touch \"$CARGO_HOME/marker\" && echo cache-ok; \
         touch ~/new 2>&1 | grep -c 'Read-only'; touch made && echo ws-ok",
        outside.display()
    );
    let r = b.sh_in(&jail, &script, None).await;
    assert_eq!(r.exit_code, Some(0), "{r:?}");
    assert_eq!(
        r.stdout,
        "outside text\nplain notes\nssh:[] env:[] cred:[] chats:[] run:[]\ntool-ok\ncache-ok\n1\nws-ok\n",
        "{r:?}"
    );
    assert!(caches.join("cargo/marker").exists());
    assert!(b.ws.join("made").exists());
    // Unix sockets stay refused in this view too.
    let r = b
        .sh_in(
            &jail,
            "python3 -c 'import socket; socket.socket(socket.AF_UNIX)' 2>&1 | grep -c 'not supported'",
            None,
        )
        .await;
    assert_eq!(r.stdout.trim(), "1", "{r:?}");
}

#[tokio::test]
async fn the_toolchains_view_sees_only_the_workspace_and_the_toolchains() {
    let Some((b, outside, caches, _root)) = viewed().await else {
        return;
    };
    let jail = b.viewed_jail(View::Toolchains);
    let script = format!(
        "cat {} 2>/dev/null || echo no-outside; ls -A ~; faketool; \
         touch \"$CARGO_HOME/marker2\" && echo cache-ok",
        outside.display()
    );
    let r = b.sh_in(&jail, &script, None).await;
    assert_eq!(r.exit_code, Some(0), "{r:?}");
    assert_eq!(r.stdout, "no-outside\n.cargo\ntool-ok\ncache-ok\n", "{r:?}");
    assert!(caches.join("cargo/marker2").exists());
}

/// kb d195's gate, by hand, with this machine's own toolchains (the home in
/// VIY_SCAN_HOME): a synthetic crate with one dependency fetched once
/// through the egress proxy in the toolchains view, then tested offline in
/// the host view; a synthetic npm package installed the same way, then
/// tested offline. Reaches crates.io and npm's registry.
/// `VIY_SCAN_HOME=$HOME cargo test -p viy-tools --lib real_toolchains --
/// --ignored --nocapture`
#[tokio::test]
#[ignore = "uses this machine's toolchains and the internet"]
async fn real_toolchains_fetch_once_then_work_offline() {
    let Some(home) = std::env::var_os("VIY_SCAN_HOME").map(PathBuf::from) else {
        eprintln!("skipped: set VIY_SCAN_HOME");
        return;
    };
    let Some(mut b) = sandbox().await else { return };
    let state = OutsideTmp(Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
        "../../target/live-toolchains-{}",
        std::process::id()
    )));
    let mounts: Vec<PathBuf> = crate::mounts::mount_table()
        .into_iter()
        .map(|v| v.target)
        .collect();
    let v = HostView::scan(
        &home,
        &[],
        &mounts,
        state.0.join("sandbox-cache"),
        std::env::var_os("PATH").as_deref(),
        &AtomicBool::new(false),
    );
    eprintln!(
        "scan: {} ms, incomplete {:?}",
        v.scan.as_millis(),
        v.incomplete
    );
    b.host.home = home;
    b.host.view = Some(Arc::new(v));
    let put = |p: &Path, text: &str| {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, text).unwrap();
    };
    put(
        &b.ws.join("Cargo.toml"),
        "[package]\nname = \"probe\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
         [dependencies]\nitoa = \"1\"\n",
    );
    put(
        &b.ws.join("src/lib.rs"),
        "pub fn f(n: u32) -> String { itoa::Buffer::new().format(n).to_string() }\n\
         #[test]\nfn seven() { assert_eq!(f(7), \"7\"); }\n",
    );
    put(
        &b.ws.join("pkg/package.json"),
        "{\"name\": \"probe\", \"version\": \"1.0.0\", \"scripts\": {\"test\": \"node test.js\"}}\n",
    );
    put(
        &b.ws.join("pkg/test.js"),
        "const isNumber = require('is-number');\nrequire('assert').ok(isNumber(5));\n\
         console.log('node-ok');\n",
    );
    let online = |cmd: &str| {
        let jail = Jail {
            net: Net::Proxy,
            view: View::Toolchains,
            ..b.jail()
        };
        let proxy: Arc<dyn Egress> = Arc::new(Proxy::new(Policy::new(cmd, [], "")));
        (jail, proxy)
    };
    for cmd in [
        "cargo fetch 2>&1 | tail -3",
        "cd pkg && npm install --no-audit --no-fund is-number@7 2>&1 | tail -3",
    ] {
        let (jail, proxy) = online(cmd);
        let r = run(
            &b.host,
            &jail,
            &["bash".into(), "-c".into(), cmd.into()],
            Duration::from_secs(180),
            Some(proxy),
        )
        .await
        .unwrap();
        eprintln!("{cmd}: {r:?}");
        assert_eq!(r.exit_code, Some(0), "{cmd}: {r:?}");
    }
    let offline = b.viewed_jail(View::Host);
    let r = b
        .sh_in(
            &offline,
            "CARGO_TARGET_DIR=target cargo test --offline -q --lib 2>&1 | tail -3; \
             cd pkg && npm test --silent",
            None,
        )
        .await;
    eprintln!("offline: {r:?}");
    assert_eq!(r.exit_code, Some(0), "{r:?}");
    assert!(r.stdout.contains("test result: ok. 1 passed"), "{r:?}");
    assert!(r.stdout.contains("node-ok"), "{r:?}");
    assert!(state.0.join("sandbox-cache/cargo/registry").is_dir());
    assert!(state.0.join("sandbox-cache/npm").is_dir());
}

/// kb d195, by hand, on this machine's home (VIY_SCAN_HOME): in the host
/// view each private place is empty or absent and each toolchain there.
/// Prints names and counts only, never what a file holds.
/// `VIY_SCAN_HOME=$HOME cargo test -p viy-tools --lib real_home_private --
/// --ignored --nocapture`
#[tokio::test]
#[ignore = "reads this machine's home"]
async fn real_home_private_places_are_hidden() {
    let Some(home) = std::env::var_os("VIY_SCAN_HOME").map(PathBuf::from) else {
        eprintln!("skipped: set VIY_SCAN_HOME");
        return;
    };
    let Some(mut b) = sandbox().await else { return };
    let state = OutsideTmp(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(format!("../../target/live-private-{}", std::process::id())),
    );
    let mounts: Vec<PathBuf> = crate::mounts::mount_table()
        .into_iter()
        .map(|v| v.target)
        .collect();
    let v = HostView::scan(
        &home,
        &[],
        &mounts,
        state.0.join("sandbox-cache"),
        std::env::var_os("PATH").as_deref(),
        &AtomicBool::new(false),
    );
    b.host.home = home;
    b.host.view = Some(Arc::new(v));
    // Each: how many entries a folder lists, or how many bytes a file has
    // (0 when absent, hidden or masked).
    let private = [
        "~/.ssh",
        "~/.gnupg",
        "~/.nebius",
        "~/.apify",
        "~/.grok",
        "~/.kiro",
        "~/.pi",
        "~/.android",
        "~/.gitkraken",
        "~/.ollama",
        "~/.claude-alt",
        "~/.codex",
        "~/.copilot",
        "~/.config/gh",
        "~/.local/share",
        "~/.local/state",
        "~/.cache",
        "~/.mozilla",
        "~/.steam",
        "~/.cargo/registry",
        "~/Downloads",
        "~/.bashrc",
        "~/.bash_history",
        "~/.npmrc",
        "~/.claude.json",
        "/var/log",
        "/var/crash",
        "/var/mail",
        "/media",
        "/mnt",
    ];
    let shown = [
        "~/.cargo/bin",
        "~/.rustup/toolchains",
        "~/.nvm/versions",
        "~/.local/bin",
        "~/.gitconfig",
        "~/Documents",
    ];
    let count = |p: &str| {
        format!(
            "p={p}; if [ -d $p ]; then ls -A $p 2>/dev/null | wc -l; \
             elif [ -e $p ]; then wc -c < $p 2>/dev/null || echo 0; else echo 0; fi"
        )
    };
    let script: Vec<String> = private.iter().chain(&shown).map(|p| count(p)).collect();
    let r = b
        .sh_in(&b.viewed_jail(View::Host), &script.join("; "), None)
        .await;
    assert_eq!(r.exit_code, Some(0), "{r:?}");
    let counts: Vec<u64> = r
        .stdout
        .lines()
        .map(|l| l.trim().parse().unwrap_or(u64::MAX))
        .collect();
    assert_eq!(counts.len(), private.len() + shown.len(), "{r:?}");
    for (p, n) in private.iter().zip(&counts) {
        eprintln!("private {p}: {n}");
    }
    for (p, n) in shown.iter().zip(&counts[private.len()..]) {
        eprintln!("shown {p}: {n}");
    }
    assert!(counts[..private.len()].iter().all(|n| *n == 0), "{r:?}");
    assert!(counts[private.len()..].iter().all(|n| *n > 0), "{r:?}");
}
