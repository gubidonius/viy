//! The bubblewrap sandbox run_shell's commands run in. The sandbox is the
//! security boundary for run_shell: what the approval layer decides on top of
//! it is about intent; this is what a command physically cannot do.
//!
//! What a sandboxed command sees:
//! - /usr, /etc, /opt read-only; nothing else from the host filesystem;
//! - `$HOME` an empty in-memory folder, so ~/.ssh, ~/.config, token caches
//!   and other projects are absent (the toolbox is bound read-only when the
//!   caller passes it); `/tmp` the chat's own folder when the caller passes
//!   one ([`ChatTmp`]), else an empty in-memory one;
//! - the workspace read-write, except the protected paths (the clients'
//!   code, `.git`, `.venv`, git's core.hooksPath, ...: [`protected_existing`])
//!   bound read-only, and secret files (env files, private keys, credential
//!   files) masked with an empty file;
//! - with `git_dir`, the model's own repository read-write at
//!   `<workspace>/.git`, over the real one, which is read-only at
//!   [`HOST_GIT`];
//! - the folders the user lent with `/mount`, at their own path, read-only
//!   unless the user chose rw;
//! - no /run (no ssh-agent, session bus, keyring or systemd --user sockets);
//!   its own pid namespace and /proc; every process it started dies with it;
//! - an empty environment apart from PATH, HOME, LANG and a few more;
//! - its own network namespace with only a loopback: no network unless the
//!   call was escalated. Escalated ([`Net::Proxy`], the default), the only
//!   way out is the egress proxy on 127.0.0.1:3128 inside, served by the
//!   client; [`Net::Host`] (SANDBOX_NET=host) shares the host's network.
//!   In every mode the seccomp filter ([`seccomp`]) refuses Unix and vsock
//!   sockets.
//!
//! That is the narrow view ([`View::Narrow`]), which the client's own helpers
//! keep. run_shell's commands get one of two others (kb d195, [`view`]):
//! without network the whole machine read-only with private places hidden
//! ([`View::Host`]), with network the narrow view plus the toolchains
//! ([`View::Toolchains`]); both with the sandbox's own caches.
//!
//! viy protects both tools' names and code (kb d014); the names a command sees
//! are viy's (`VIY_SANDBOX`, `/run/viy/host.git`, the launcher's `viy:` lines;
//! flags F21, kb d131).

pub mod launch;
pub mod seccomp;
mod tmp;
pub mod view;

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::io::Write as _;
use std::os::fd::AsRawFd;
use std::os::fd::OwnedFd;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use std::time::Duration;

pub use launch::Egress;
pub use launch::NetSetupError;
pub use tmp::ChatTmp;
pub use view::HostView;
use viy_exec::sandboxed;

use crate::guard;
use crate::mounts;
use crate::mounts::Mount;
use crate::resolve::resolve;

/// The PATH a sandboxed command starts with, before the toolbox's.
pub const SANDBOX_PATH: &str = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";

/// Where the egress proxy listens inside a proxied sandbox.
pub const PROXY_HOST: [u8; 4] = [127, 0, 0, 1];
pub const PROXY_PORT: u16 = 3128;
pub const PROXY_URL: &str = "http://127.0.0.1:3128";

/// Where a sandbox with its own repository sees the real `.git`.
pub const HOST_GIT: &str = "/run/viy/host.git";

/// What a proxied command's environment says about the proxy
/// (netaccess/stage6-egress-proxy.md section 2): NO_PROXY empty so nothing
/// bypasses it; npm reads its own names first; NODE_USE_ENV_PROXY makes
/// Node's fetch honour the rest.
pub const PROXY_ENV: [(&str, &str); 11] = [
    ("HTTP_PROXY", PROXY_URL),
    ("HTTPS_PROXY", PROXY_URL),
    ("http_proxy", PROXY_URL),
    ("https_proxy", PROXY_URL),
    ("ALL_PROXY", PROXY_URL),
    ("all_proxy", PROXY_URL),
    ("npm_config_proxy", PROXY_URL),
    ("npm_config_https_proxy", PROXY_URL),
    ("NO_PROXY", ""),
    ("no_proxy", ""),
    ("NODE_USE_ENV_PROXY", "1"),
];

/// How many secret files are masked in one tree.
pub const SECRET_LIMIT: usize = 200;

/// A sandboxed command's network.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Net {
    /// A loopback only.
    Off,
    /// The egress proxy only.
    Proxy,
    /// The host's network: its loopback and the LAN too.
    Host,
}

/// The network a SANDBOX_NET value asks for: empty is none, `host` the host's,
/// anything else the proxy, so an unknown value never widens access.
pub fn net_mode(value: &str) -> Net {
    match value {
        "" => Net::Off,
        "host" => Net::Host,
        _ => Net::Proxy,
    }
}

/// What the sandbox takes from the machine: the same for every command of
/// a chat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Host {
    /// `$HOME`, empty inside.
    pub home: PathBuf,
    /// `$USER` and `$LANG` inside, from this process's.
    pub user: String,
    pub lang: String,
    /// The clients' own code ([`guard::client_paths`]), bound read-only
    /// where it lies in the workspace.
    pub clients: Vec<PathBuf>,
    /// The chat's views of the machine ([`HostView::scan`]); without one,
    /// every jail gets the narrow view.
    pub view: Option<Arc<HostView>>,
}

impl Host {
    /// For `home`, with USER and LANG from the environment ("user" and
    /// "C.UTF-8" without them) and the clients' paths.
    pub fn new(home: PathBuf, clients: Vec<PathBuf>) -> Self {
        let var =
            |name: &str, default: &str| std::env::var(name).unwrap_or_else(|_| default.to_string());
        Self {
            home,
            user: var("USER", "user"),
            lang: var("LANG", "C.UTF-8"),
            clients,
            view: None,
        }
    }
}

/// What a command sees of the machine beyond the workspace (kb d195).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum View {
    /// /usr, /etc, /opt and an empty `$HOME`: the narrow view, for the client's
    /// own helpers.
    #[default]
    Narrow,
    /// The narrow view with the toolchains read-only and the sandbox's own
    /// caches: run_shell with network.
    Toolchains,
    /// The whole machine read-only, private places hidden, the sandbox's
    /// own caches: run_shell without network. Offline only.
    Host,
}

/// One command's sandbox.
#[derive(Debug, Clone, Copy)]
pub struct Jail<'a> {
    pub workspace: &'a Path,
    pub project_dir: &'a Path,
    pub net: Net,
    /// The workspace and rw mounts read-only too: the explore helpers
    /// only look.
    pub readonly: bool,
    /// The chat's /tmp ([`ChatTmp`]); an empty one without.
    pub tmp_dir: Option<&'a Path>,
    /// Host folders bound read-only at their own path (the toolbox).
    pub ro_paths: &'a [PathBuf],
    /// Appended to PATH, after the system folders.
    pub path_extra: &'a [PathBuf],
    pub mounts: &'a [Mount],
    /// The model's own repository, over the workspace's `.git`.
    pub git_dir: Option<&'a Path>,
    /// What it sees beyond the workspace; with no [`Host::view`], or with
    /// [`View::Host`] and a network, the narrow view.
    pub view: View,
}

impl<'a> Jail<'a> {
    /// A sandbox for `workspace` with nothing else: no network, no mounts.
    pub fn new(workspace: &'a Path, project_dir: &'a Path) -> Self {
        Self {
            workspace,
            project_dir,
            net: Net::Off,
            readonly: false,
            tmp_dir: None,
            ro_paths: &[],
            path_extra: &[],
            mounts: &[],
            git_dir: None,
            view: View::Narrow,
        }
    }
}

/// An entry as `os.walk` sorts it: a folder (a link to one counting as
/// one), or a file (anything else, a broken link included).
enum Entry {
    Dir { link: bool },
    File,
}

/// The entries of `dir`: (path, name, kind).
fn entries(dir: &Path) -> Vec<(PathBuf, String, Entry)> {
    let Ok(read) = fs::read_dir(dir) else {
        return Vec::new();
    };
    read.flatten()
        .filter_map(|e| {
            let kind = e.file_type().ok()?;
            let path = e.path();
            // Only a link needs the stat that follows it.
            let link = kind.is_symlink();
            let entry = if kind.is_dir() || link && path.is_dir() {
                Entry::Dir { link }
            } else {
                Entry::File
            };
            Some((path, e.file_name().to_string_lossy().into_owned(), entry))
        })
        .collect()
}

/// The existing paths in workspace `ws` to bind read-only: the clients' code
/// inside it; at the workspace root, and at the project root when that is
/// inside the workspace, every protected name and `*.egg-info`; a protected
/// folder anywhere below (a vendored repository's `.git`, a subproject's
/// venv); and the hooks folder of each of those repositories, or the workspace
/// itself when it lies in one. Resolved, parents before children.
pub fn protected_existing(ws: &Path, project_dir: &Path, clients: &[PathBuf]) -> Vec<PathBuf> {
    let ws = resolve(ws);
    let project_dir = resolve(project_dir);
    // bwrap refuses a bind whose source is missing, and viy's list names
    // build files a tree may not have.
    let mut out: Vec<PathBuf> = clients
        .iter()
        .filter(|c| c.starts_with(&ws) && c.exists())
        .cloned()
        .collect();
    let mut roots = vec![ws.clone()];
    if project_dir != ws {
        roots.push(project_dir);
    }
    for root in roots.iter().filter(|r| r.starts_with(&ws)) {
        for name in guard::PROTECTED_DIRS
            .iter()
            .chain(&guard::PROTECTED_ROOT_FILES)
        {
            let p = root.join(name);
            if p.exists() {
                out.push(p);
            }
        }
        // As pathlib's glob, hidden names match too; a broken link has
        // nothing to protect, and bwrap refuses a missing source.
        if let Ok(entries) = fs::read_dir(root) {
            out.extend(
                entries
                    .flatten()
                    .filter(|e| e.file_name().to_string_lossy().ends_with(".egg-info"))
                    .map(|e| e.path())
                    .filter(|p| p.exists()),
            );
        }
    }
    // Nested protected folders (a vendored repo's .git, a subproject's
    // venv) and existing files with their names (a submodule's .git file);
    // links to folders are not walked into.
    let mut stack = vec![ws.clone()];
    while let Some(dir) = stack.pop() {
        for (path, name, kind) in entries(&dir) {
            let protected = guard::PROTECTED_DIRS.contains(&name.as_str());
            match kind {
                Entry::Dir { link } if !protected => {
                    if !link && !mounts::WALK_SKIP.contains(&name.as_str()) {
                        stack.push(path);
                    }
                }
                Entry::File if protected && !path.exists() => {}
                _ if protected => out.push(path),
                _ => {}
            }
        }
    }
    let gits: BTreeSet<PathBuf> = out
        .iter()
        .filter(|p| p.file_name().is_some_and(|n| n == ".git"))
        .cloned()
        .collect();
    out.extend(
        guard::git_hooks_dirs(&gits, &ws)
            .into_iter()
            // One that holds the workspace makes all of it read-only.
            .map(|hooks| {
                if ws.starts_with(&hooks) {
                    ws.clone()
                } else {
                    hooks
                }
            })
            .filter(|hooks| hooks.exists()),
    );
    // What a .git file points git at, when it lies in the workspace: its
    // hooks run on the host like .git/hooks.
    let targets: Vec<PathBuf> = gits
        .iter()
        .filter_map(|p| guard::gitdir_target(p))
        .filter(|t| t != &ws && t.starts_with(&ws) && t.exists())
        .collect();
    out.extend(targets);
    let unique: BTreeSet<PathBuf> = out.iter().map(|p| resolve(p)).collect();
    let mut sorted: Vec<PathBuf> = unique.into_iter().collect();
    sorted.sort_by_key(|p| p.components().count());
    sorted
}

/// bwrap's command line up to the `--` before the command. `seccomp_fd` is the
/// descriptor bwrap reads the filter from.
pub fn bwrap_argv(host: &Host, jail: &Jail<'_>, seccomp_fd: i32) -> Vec<OsString> {
    let ws = resolve(jail.workspace);
    let views = host.view.as_deref();
    let view = effective_view(jail, views);
    let mut a: Vec<OsString> = Vec::new();
    let mut push = |items: &[&dyn AsRef<std::ffi::OsStr>]| {
        a.extend(items.iter().map(|s| s.as_ref().to_os_string()));
    };
    let fd = seccomp_fd.to_string();
    push(&[
        &"bwrap",
        &"--unshare-all",
        &"--die-with-parent",
        &"--new-session",
        &"--seccomp",
        &fd,
    ]);
    if view == View::Host {
        // The whole machine read-only; its own /proc and /dev, no /run (no
        // ssh-agent, session bus or keyring sockets).
        push(&[
            &"--ro-bind",
            &"/",
            &"/",
            &"--proc",
            &"/proc",
            &"--dev",
            &"/dev",
            &"--tmpfs",
            &"/run",
        ]);
    } else {
        push(&[
            &"--ro-bind",
            &"/usr",
            &"/usr",
            &"--symlink",
            &"usr/bin",
            &"/bin",
            &"--symlink",
            &"usr/sbin",
            &"/sbin",
            &"--symlink",
            &"usr/lib",
            &"/lib",
            &"--symlink",
            &"usr/lib64",
            &"/lib64",
            &"--ro-bind",
            &"/etc",
            &"/etc",
            &"--ro-bind-try",
            &"/opt",
            &"/opt",
            &"--proc",
            &"/proc",
            &"--dev",
            &"/dev",
        ]);
    }
    match jail.tmp_dir {
        Some(tmp) => push(&[&"--bind", &tmp, &"/tmp"]),
        None => push(&[&"--tmpfs", &"/tmp"]),
    }
    if view == View::Host {
        push(&[&"--tmpfs", &"/var/tmp"]);
    } else {
        // The root is bwrap's own tmpfs: only what is mounted exists.
        push(&[&"--tmpfs", &"/var/tmp", &"--dir", &host.home]);
    }
    if jail.net == Net::Host {
        // /etc/resolv.conf points at systemd-resolved's stub under /run.
        push(&[
            &"--share-net",
            &"--ro-bind-try",
            &"/run/systemd/resolve",
            &"/run/systemd/resolve",
        ]);
    }
    if let Some(v) = views.filter(|_| view != View::Narrow) {
        let mut layers = Layers::default();
        if view == View::Host {
            // Mount points under $HOME, from the table now: hidden by path,
            // never looked at (a hung network mount would hang the stat).
            let table: Vec<PathBuf> = mounts::mount_table()
                .into_iter()
                .map(|m| m.target)
                .collect();
            let under_home = view::mounts_under(&v.home, &table);
            let (dot_dirs, dot_files) = v.dot_entries(&under_home);
            // Logs, crash dumps and mail; the drives (shown only when lent
            // with /mount, bound below, which taints; /run/media is under
            // /run); every dot-entry of the home but the toolchains, as it
            // is now; the hidden folders.
            let dirs = view::SYSTEM_DIRS
                .iter()
                .chain(
                    mounts::DRIVE_ROOTS
                        .iter()
                        .filter(|d| !d.starts_with("/run")),
                )
                .map(PathBuf::from)
                .chain(dot_dirs)
                .chain(v.hide_dirs.iter().cloned());
            for d in dirs {
                if let Some(d) = layers.hide(&d) {
                    push(&[&"--tmpfs", &d]);
                }
            }
            for m in &under_home {
                if layers.hide_mount(m) {
                    push(&[&"--tmpfs", m]);
                }
            }
            for f in &dot_files {
                if let Some(f) = layers.mask(f) {
                    push(&[&"--ro-bind", &"/dev/null", &f]);
                }
            }
        }
        // Shown again inside the hidden dot-folders (~/.local/bin).
        for t in &v.toolchains {
            layers.show(t);
            push(&[&"--ro-bind-try", t, t]);
        }
        for d in &v.tool_hide_dirs {
            if let Some(d) = layers.hide(d) {
                push(&[&"--tmpfs", &d]);
            }
        }
        let host_files = v.hide_files.iter().filter(|_| view == View::Host);
        for f in host_files.chain(&v.tool_secrets) {
            if let Some(f) = layers.mask(f) {
                push(&[&"--ro-bind", &"/dev/null", &f]);
            }
        }
        if v.caches.is_dir() {
            push(&[&"--bind", &v.caches, &v.caches]);
        }
    }
    let bind = |rw: bool| if rw { "--bind" } else { "--ro-bind" };
    push(&[&bind(!jail.readonly), &ws, &ws]);
    for p in protected_existing(&ws, jail.project_dir, &host.clients) {
        push(&[&"--ro-bind", &p, &p]);
    }
    for p in mounts::secret_files(&ws, SECRET_LIMIT) {
        push(&[&"--ro-bind", &"/dev/null", &p]);
    }
    if let Some(git) = jail.git_dir {
        // After the protected binds, so it covers the real .git's.
        let real = ws.join(".git");
        push(&[
            &bind(!jail.readonly),
            &git,
            &real,
            &"--ro-bind",
            &real,
            &HOST_GIT,
        ]);
    }
    for p in jail.ro_paths {
        push(&[&"--ro-bind-try", p, p]);
    }
    for m in jail.mounts {
        let rw = m.rw && !jail.readonly;
        push(&[&bind(rw), &m.path, &m.path]);
        if rw {
            for p in protected_existing(&m.path, &m.path, &host.clients) {
                push(&[&"--ro-bind", &p, &p]);
            }
            for p in mounts::secret_files(&m.path, SECRET_LIMIT) {
                push(&[&"--ro-bind", &"/dev/null", &p]);
            }
        } else {
            for p in m.secrets.iter().filter(|p| p.exists()) {
                push(&[&"--ro-bind", &"/dev/null", p]);
            }
        }
    }
    push(&[&"--chdir", &ws, &"--clearenv"]);
    let toolchains = views.filter(|_| view != View::Narrow);
    let mut path = OsString::new();
    for p in toolchains.iter().flat_map(|v| &v.path) {
        path.push(p);
        path.push(":");
    }
    path.push(SANDBOX_PATH);
    for p in jail.path_extra {
        path.push(":");
        path.push(p);
    }
    let home = host.home.as_os_str().to_os_string();
    let mut env: Vec<(&str, OsString)> = vec![
        ("PATH", path),
        ("HOME", home),
        ("USER", host.user.clone().into()),
        ("LANG", host.lang.clone().into()),
        ("TERM", "dumb".into()),
        ("TMPDIR", "/tmp".into()),
        ("VIY_SANDBOX", "1".into()),
    ];
    if let Some(v) = toolchains {
        if v.caches.is_dir() {
            env.extend(
                v.cache_env()
                    .into_iter()
                    .map(|(k, p)| (k, p.into_os_string())),
            );
        }
        let rustup = v.home.join(".rustup");
        if v.toolchains.contains(&rustup) {
            env.push(("RUSTUP_HOME", rustup.into_os_string()));
        }
    }
    if jail.net == Net::Proxy {
        env.extend(PROXY_ENV.iter().map(|(k, v)| (*k, OsString::from(v))));
    }
    for (k, v) in &env {
        push(&[&"--setenv", k, v]);
    }
    a
}

/// The hiding a view does, in order, each target resolved first: bwrap
/// mounts through links, and a mount on what an earlier tmpfs hid fails and
/// stops the sandbox. So a target already hidden is left alone, one a
/// toolchain shows again counts as shown, and one gone (or no longer a
/// folder or a regular file) is skipped.
#[derive(Default)]
struct Layers(Vec<(PathBuf, bool)>);

impl Layers {
    /// Whether `p` (resolved) is still visible: the deepest layer over it
    /// decides, the later of two at the same depth.
    fn visible(&self, p: &Path) -> bool {
        let mut best: Option<(usize, bool)> = None;
        for (layer, shown) in &self.0 {
            if p.starts_with(layer) {
                let depth = layer.components().count();
                if best.is_none_or(|(d, _)| depth >= d) {
                    best = Some((depth, *shown));
                }
            }
        }
        best.is_none_or(|(_, shown)| shown)
    }

    /// The folder to put an empty tmpfs on, or `None`.
    fn hide(&mut self, p: &Path) -> Option<PathBuf> {
        let c = fs::canonicalize(p).ok().filter(|c| c.is_dir())?;
        if !self.visible(&c) {
            return None;
        }
        self.0.push((c.clone(), false));
        Some(c)
    }

    /// The regular file to put /dev/null on, or `None`.
    fn mask(&self, p: &Path) -> Option<PathBuf> {
        let c = fs::canonicalize(p).ok().filter(|c| c.is_file())?;
        self.visible(&c).then_some(c)
    }

    /// A mount point, by its path from the mount table: never resolved or
    /// looked at. `true` when it is still visible, and now hidden.
    fn hide_mount(&mut self, p: &Path) -> bool {
        if !self.visible(p) {
            return false;
        }
        self.0.push((p.to_path_buf(), false));
        true
    }

    fn show(&mut self, p: &Path) {
        if let Ok(c) = fs::canonicalize(p) {
            self.0.push((c, true));
        }
    }
}

/// The view `jail` gets: [`View::Host`] only offline and with a complete
/// scan, else the toolchains view; the narrow one without a scan.
pub fn effective_view(jail: &Jail<'_>, views: Option<&HostView>) -> View {
    match (jail.view, views) {
        (View::Narrow, _) | (_, None) => View::Narrow,
        (View::Host, Some(v)) if v.incomplete.is_none() && jail.net == Net::Off => View::Host,
        _ => View::Toolchains,
    }
}

/// What a sandboxed command left.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ran {
    /// `None` when it timed out or did not run.
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub stdout: String,
    pub stderr: String,
    /// Why a proxied command did not run: its network could not be set up,
    /// and there is no fallback to the host's.
    pub net_error: Option<String>,
}

/// The launcher a proxied sandbox runs first: the real one, or a test's.
#[derive(Debug, Clone, Copy)]
pub struct Launcher<'a> {
    pub argv: &'a [&'a str],
    pub code: &'a str,
}

impl Launcher<'static> {
    pub const RPCTL: Self = Self {
        argv: &launch::LAUNCHER_ARGV,
        code: launch::LAUNCHER,
    };
}

/// A pipe holding the seccomp program, its read end for bwrap.
fn seccomp_pipe() -> io::Result<OwnedFd> {
    let mut fds = [0; 2];
    // SAFETY: pipe2 fills two descriptors, which are taken at once.
    if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: both are fresh descriptors this function owns.
    let (r, w) = unsafe {
        use std::os::fd::FromRawFd;
        (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1]))
    };
    // 8 bytes an instruction, far below the pipe's buffer.
    fs::File::from(w).write_all(&seccomp::program())?;
    Ok(r)
}

/// Runs `argv` in the sandbox `jail` describes, for at most `timeout`. A
/// proxied jail's port is served by `proxy` for exactly as long as the command
/// runs; if the handover fails the command does not run and [`Ran::net_error`]
/// says why. Fails only when the sandbox could not be started at all.
pub async fn run(
    host: &Host,
    jail: &Jail<'_>,
    argv: &[OsString],
    timeout: Duration,
    proxy: Option<Arc<dyn Egress>>,
) -> io::Result<Ran> {
    run_with(host, jail, argv, timeout, proxy, Launcher::RPCTL).await
}

/// [`run`] with another `launcher`.
pub async fn run_with(
    host: &Host,
    jail: &Jail<'_>,
    argv: &[OsString],
    timeout: Duration,
    proxy: Option<Arc<dyn Egress>>,
    launcher: Launcher<'_>,
) -> io::Result<Ran> {
    let proxy = match (jail.net, proxy) {
        (Net::Proxy, Some(p)) => Some(p),
        (Net::Proxy, None) => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "a proxied sandbox needs an egress proxy",
            ));
        }
        _ => None,
    };
    // Closes the proxy however this ends, Ctrl-C (a dropped future) included.
    let _closing = proxy.clone().map(Closing::new);
    let seccomp = seccomp_pipe()?;
    // The walks and `git config` behind the argv block: off the runtime.
    let (owned, fd) = (OwnedJail::of(jail), seccomp.as_raw_fd());
    let host_ = host.clone();
    let mut args = tokio::task::spawn_blocking(move || bwrap_argv(&host_, &owned.jail(), fd))
        .await
        .map_err(io::Error::other)?;
    let program = args.remove(0);
    args.push("--".into());
    let mut pass_fds = vec![seccomp];
    let mut ours = None;
    if proxy.is_some() {
        let (mine, theirs) = std::os::unix::net::UnixStream::pair()?;
        args.extend(launcher.argv.iter().map(OsString::from));
        args.push(launcher.code.into());
        args.push(theirs.as_raw_fd().to_string().into());
        args.push("--".into());
        pass_fds.push(OwnedFd::from(theirs));
        ours = Some(mine);
    }
    args.extend(argv.iter().cloned());
    let path = std::env::var_os("PATH").unwrap_or_else(|| SANDBOX_PATH.into());
    let running = sandboxed::spawn(sandboxed::Spec {
        program,
        args,
        cwd: resolve(jail.workspace),
        env: vec![("PATH".into(), path)],
        pass_fds,
    })?;
    if let (Some(proxy), Some(mut sock)) = (proxy, ours) {
        let serving = Arc::clone(&proxy);
        let gone = _closing.as_ref().map(|c| Arc::clone(&c.gone));
        let handed = tokio::task::spawn_blocking(move || {
            let r = launch::take_listener(&mut sock, serving.as_ref());
            // The caller went away while this ran: whatever it served goes.
            if gone.is_some_and(|g| g.load(Ordering::SeqCst)) {
                serving.close();
            }
            (r, sock)
        })
        .await;
        // The launcher's end stays open until the command ends.
        let (result, _sock) = match handed {
            Ok((r, sock)) => (r, Some(sock)),
            Err(e) => (
                Err(NetSetupError(format!("the handover failed ({e})"))),
                None,
            ),
        };
        let ran = match result {
            Err(NetSetupError(mut why)) => {
                let (out, err) = running.abandon().await;
                if let Some(last) = err.lines().rev().find(|l| !l.trim().is_empty()) {
                    why.push_str(&format!(" ({})", last.trim()));
                }
                why.push_str(
                    "; the command did not run. Network commands need python3 in /usr for \
                     the proxy launcher; there is no fallback to the host network",
                );
                Ran {
                    exit_code: None,
                    timed_out: false,
                    stdout: out,
                    stderr: err,
                    net_error: Some(why),
                }
            }
            Ok(()) => finished(running.finish(timeout, true).await),
        };
        // The listener and every connection (and again by `_closing`).
        proxy.close();
        return Ok(ran);
    }
    Ok(finished(running.finish(timeout, true).await))
}

/// Closes the proxy when dropped, and says so to a handover still running.
struct Closing {
    proxy: Arc<dyn Egress>,
    gone: Arc<AtomicBool>,
}

impl Closing {
    fn new(proxy: Arc<dyn Egress>) -> Self {
        Self {
            proxy,
            gone: Arc::default(),
        }
    }
}

impl Drop for Closing {
    fn drop(&mut self) {
        self.gone.store(true, Ordering::SeqCst);
        self.proxy.close();
    }
}

/// A [`Jail`] that owns its paths, to build the argv on another thread.
struct OwnedJail {
    workspace: PathBuf,
    project_dir: PathBuf,
    net: Net,
    readonly: bool,
    tmp_dir: Option<PathBuf>,
    ro_paths: Vec<PathBuf>,
    path_extra: Vec<PathBuf>,
    mounts: Vec<Mount>,
    git_dir: Option<PathBuf>,
    view: View,
}

impl OwnedJail {
    fn of(j: &Jail<'_>) -> Self {
        Self {
            workspace: j.workspace.to_path_buf(),
            project_dir: j.project_dir.to_path_buf(),
            net: j.net,
            readonly: j.readonly,
            tmp_dir: j.tmp_dir.map(Path::to_path_buf),
            ro_paths: j.ro_paths.to_vec(),
            path_extra: j.path_extra.to_vec(),
            mounts: j.mounts.to_vec(),
            git_dir: j.git_dir.map(Path::to_path_buf),
            view: j.view,
        }
    }

    fn jail(&self) -> Jail<'_> {
        Jail {
            workspace: &self.workspace,
            project_dir: &self.project_dir,
            net: self.net,
            readonly: self.readonly,
            tmp_dir: self.tmp_dir.as_deref(),
            ro_paths: &self.ro_paths,
            path_extra: &self.path_extra,
            mounts: &self.mounts,
            git_dir: self.git_dir.as_deref(),
            view: self.view,
        }
    }
}

fn finished(done: sandboxed::Finished) -> Ran {
    Ran {
        exit_code: done.exit_code,
        timed_out: done.timed_out,
        stdout: done.stdout,
        stderr: done.stderr,
        net_error: None,
    }
}

/// `program` on PATH, executable, as `shutil.which` finds it.
fn on_path(program: &str) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    std::env::var_os("PATH").is_some_and(|path| {
        std::env::split_paths(&path)
            .filter(|d| d.is_absolute())
            .filter_map(|d| fs::metadata(d.join(program)).ok())
            .any(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    })
}

/// `Ok(())` when commands can be sandboxed here, else why not: x86_64, bwrap on
/// PATH, and `true` running in it.
pub async fn available(host: &Host) -> Result<(), String> {
    let arch = std::env::consts::ARCH;
    if arch != "x86_64" {
        return Err(format!(
            "the seccomp filter is x86_64-only (this is {arch})"
        ));
    }
    if !on_path("bwrap") {
        return Err("bubblewrap (bwrap) is not installed".into());
    }
    let dir = tmp::scratch_dir().map_err(|e| format!("bwrap failed: {e}"))?;
    let jail = Jail::new(dir.path(), dir.path());
    let ran = run(host, &jail, &["true".into()], Duration::from_secs(15), None).await;
    match ran {
        Ok(r) if r.exit_code == Some(0) => Ok(()),
        Ok(r) => Err(format!(
            "bwrap failed: {}",
            r.stderr.trim().lines().last().map_or_else(
                || format!("exit {}", r.exit_code.unwrap_or(-1)),
                str::to_string
            )
        )),
        Err(e) => Err(format!("bwrap failed: {e}")),
    }
}

#[cfg(test)]
#[path = "sandbox_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "sandbox_live_tests.rs"]
mod live_tests;
