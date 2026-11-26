//! What a sandboxed command sees of this machine beyond the workspace (kb
//! d195). Two views besides rpctl's narrow one ([`super::View`]):
//!
//! - **host** (run_shell without network): the whole machine read-only,
//!   with private places hidden. Under `$HOME` every dot-entry is hidden
//!   (folders empty, files empty) but the [`TOOLCHAINS`], read again from
//!   the home at every command, so a credential folder made mid-chat is
//!   hidden too: a list of what to hide always misses some tool's
//!   credentials, a list of what to show does not. Hidden besides:
//!   [`HIDDEN_DIRS`] (downloads), [`SYSTEM_DIRS`] (logs, crash dumps, mail),
//!   the drives under /media and /mnt unless lent with /mount (which
//!   taints), other file systems mounted under `$HOME` (not walked), other
//!   projects' `.viy` and `.rpctl` folders (chat histories), viy's and
//!   rpctl's own folders wherever XDG puts them, and every secret-named
//!   file the walk finds.
//! - **toolchains** (run_shell with network): the narrow view, plus the
//!   [`TOOLCHAINS`] read-only.
//!
//! In both, the toolchains' download folders ([`TOOLCHAIN_HIDDEN`]) are
//! hidden and the secret-named files in the toolchains masked; and the
//! sandbox has its own caches, read-write, one set per workspace: a cache
//! the host's builds read is code the host runs later, and one shared by
//! every project would carry what a chat with untrusted text put there into
//! another project's chats (bwrap 0.6.1 has no overlays to fake either).
//!
//! The secret-named files are found by one walk per chat
//! ([`HostView::walk`]), in parallel: the home's other entries and the
//! toolchain folders but `.rustup` (rust-lang's own files, 257499 entries
//! here), skipping [`crate::mounts::WALK_SKIP`], hidden folders, links and
//! mount points (by path, from the mount table, so a hung network mount is
//! never touched). A file made later in the chat is not masked until the
//! next chat.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::DirBuilderExt as _;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Condvar;
use std::sync::Mutex;
use std::sync::PoisonError;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use std::time::Duration;
use std::time::Instant;

use sha2::Digest as _;
use sha2::Sha256;

use crate::mounts::WALK_SKIP;
use crate::secrets::is_secret_name;

/// Under `$HOME`, shown read-only in both views; the only dot-entries the
/// host view shows. Kept small: the toolchains, git's identity, pipx's
/// venvs behind `~/.local/bin`, Python's user site.
pub const TOOLCHAINS: &[&str] = &[
    ".cargo/bin",
    ".rustup",
    ".nvm",
    ".local/bin",
    ".local/lib",
    ".local/pipx",
    ".gitconfig",
    ".config/git",
];

/// Inside the toolchains, hidden in both views: their download folders.
pub const TOOLCHAIN_HIDDEN: &[&str] = &[".rustup/downloads", ".rustup/tmp", ".nvm/.cache"];

/// Inside the toolchains, masked in both views besides what the walk finds:
/// git's credential store.
pub const TOOLCHAIN_SECRETS: &[&str] = &[".config/git/credentials"];

/// In the toolchain walk, names that are secrets there besides
/// [`is_secret_name`]'s: npm's global config (`<prefix>/etc/npmrc`).
pub const TOOLCHAIN_SECRET_NAMES: &[&str] = &["npmrc"];

/// The toolchain folders the walk leaves out: rust-lang's own release.
pub const UNWALKED_TOOLCHAINS: &[&str] = &[".rustup"];

/// Under `$HOME`, folders without a dot hidden in the host view: downloads
/// (outside text) and snap's app data.
pub const HIDDEN_DIRS: &[&str] = &["Downloads", "snap"];

/// Outside `$HOME`, hidden in the host view: logs (sudo command lines; the
/// user may be in `adm`), crash dumps (process memory), mail and spools.
pub const SYSTEM_DIRS: &[&str] = &[
    "/var/log",
    "/var/crash",
    "/var/mail",
    "/var/spool",
    "/var/snap",
];

/// Folders named so anywhere under `$HOME` are hidden in the host view:
/// other projects' chat histories, input histories and traces.
pub const HIDDEN_NAMES: &[&str] = &[".viy", ".rpctl"];

/// More secret-named files than this: the walk gives up and the host view
/// is not offered (fail closed: too many binds to trust).
pub const SECRET_LIMIT: usize = 4096;

/// The sandbox's own cache folder's parts: (variable, folder under it).
pub const CACHE_VARS: &[(&str, &str)] = &[
    ("CARGO_HOME", "cargo"),
    ("npm_config_cache", "npm"),
    ("PIP_CACHE_DIR", "pip"),
    ("UV_CACHE_DIR", "uv"),
    ("GOMODCACHE", "go/mod"),
    ("GOCACHE", "go/build"),
    ("XDG_CACHE_HOME", "xdg"),
];

/// Why the host view is not offered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Incomplete {
    /// More than [`SECRET_LIMIT`] secret-named files.
    TooManySecrets,
    /// The walk was given up (its deadline passed).
    Stopped,
    /// `$HOME` could not be read.
    Unreadable,
}

impl Incomplete {
    /// For the notice that the chat falls back to the toolchains view.
    pub fn why(self) -> String {
        match self {
            Self::TooManySecrets => {
                format!("more than {SECRET_LIMIT} secret-named files under your home")
            }
            Self::Stopped => "the look for secret files in your home did not finish in time".into(),
            Self::Unreadable => "your home could not be read".into(),
        }
    }
}

/// One chat's views of this machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostView {
    pub home: PathBuf,
    /// [`TOOLCHAINS`] that exist.
    pub toolchains: Vec<PathBuf>,
    /// This process's PATH entries inside the toolchains, in its order:
    /// ahead of the system's in both views.
    pub path: Vec<PathBuf>,
    /// This workspace's sandbox caches ([`CACHE_VARS`] under it).
    pub caches: PathBuf,
    /// Hidden in the host view as empty folders: [`HIDDEN_DIRS`], viy's
    /// and rpctl's folders, the walk's [`HIDDEN_NAMES`]. Checked again at
    /// every command.
    pub hide_dirs: Vec<PathBuf>,
    /// The mount points under `$HOME` when the scan ran: not walked. The
    /// host view hides the ones in the mount table at each command, by
    /// path, never touching them (a hung network mount would hang).
    pub mount_points: Vec<PathBuf>,
    /// Masked in the host view: the secret-named files the walk found.
    pub hide_files: Vec<PathBuf>,
    /// Hidden in both views, after the toolchains are bound:
    /// [`TOOLCHAIN_HIDDEN`].
    pub tool_hide_dirs: Vec<PathBuf>,
    /// Masked in both views: [`TOOLCHAIN_SECRETS`] and the secret-named
    /// files the walk found in the toolchains.
    pub tool_secrets: Vec<PathBuf>,
    /// Why the host view is not offered; `None` when it is.
    pub incomplete: Option<Incomplete>,
    /// How long the scan took.
    pub scan: Duration,
}

impl HostView {
    /// The views before the walk, for `home`: `guarded` hidden too (viy's
    /// and rpctl's config, state and data, wherever XDG puts them), `mounts`
    /// the mount table's targets, `caches` this workspace's, `path` this
    /// process's PATH. Cheap; the host view is not offered until [`walk`]
    /// adds the secret files ([`Incomplete::Stopped`] until then).
    pub fn base(
        home: &Path,
        guarded: &[PathBuf],
        mounts: &[PathBuf],
        caches: PathBuf,
        path: Option<&OsStr>,
    ) -> Self {
        for (_, sub) in CACHE_VARS {
            let _ = fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(caches.join(sub));
        }
        let toolchains: Vec<PathBuf> = TOOLCHAINS
            .iter()
            .map(|p| home.join(p))
            .filter(|p| p.exists())
            .collect();
        let path = path
            .map(std::env::split_paths)
            .into_iter()
            .flatten()
            .filter(|p| toolchains.iter().any(|t| p.starts_with(t)))
            .collect();
        let mut hide_dirs: Vec<PathBuf> = HIDDEN_DIRS.iter().map(|d| home.join(d)).collect();
        hide_dirs.extend(guarded.iter().cloned());
        Self {
            home: home.to_path_buf(),
            toolchains,
            path,
            caches,
            hide_dirs,
            mount_points: mounts_under(home, mounts),
            hide_files: Vec::new(),
            tool_hide_dirs: TOOLCHAIN_HIDDEN.iter().map(|d| home.join(d)).collect(),
            tool_secrets: TOOLCHAIN_SECRETS.iter().map(|f| home.join(f)).collect(),
            incomplete: Some(Incomplete::Stopped),
            scan: Duration::ZERO,
        }
    }

    /// [`HostView::base`] with the walk done: the whole scan, for tests and
    /// callers without a deadline.
    pub fn scan(
        home: &Path,
        guarded: &[PathBuf],
        mounts: &[PathBuf],
        caches: PathBuf,
        path: Option<&OsStr>,
        stop: &AtomicBool,
    ) -> Self {
        let mut v = Self::base(home, guarded, mounts, caches, path);
        v.walk(stop);
        v
    }

    /// Walks the home and the toolchains for secret-named files and
    /// [`HIDDEN_NAMES`] folders; offers the host view when it finishes.
    pub fn walk(&mut self, stop: &AtomicBool) {
        let t0 = Instant::now();
        let mut skip: HashSet<PathBuf> = self.hide_dirs.iter().cloned().collect();
        skip.extend(self.tool_hide_dirs.iter().cloned());
        // Other file systems under $HOME are not walked, so not shown.
        skip.extend(self.mount_points.iter().cloned());
        // The home's own entries without a dot (dot-entries are hidden
        // whole) and the toolchain folders.
        let mut roots = Vec::new();
        match fs::read_dir(&self.home) {
            Ok(entries) => {
                for e in entries.flatten() {
                    let dot = e.file_name().to_string_lossy().starts_with('.');
                    if !dot && !skip.contains(&e.path()) {
                        roots.push((e.path(), false));
                    }
                }
            }
            Err(_) => {
                self.incomplete = Some(Incomplete::Unreadable);
                return;
            }
        }
        for t in &self.toolchains {
            let unwalked = UNWALKED_TOOLCHAINS.iter().any(|u| t == &self.home.join(u));
            if !unwalked {
                roots.push((t.clone(), true));
            }
        }
        match walk(&roots, &skip, stop) {
            Ok((files, dirs)) => {
                for f in files {
                    if self.toolchains.iter().any(|t| f.starts_with(t)) {
                        self.tool_secrets.push(f);
                    } else {
                        self.hide_files.push(f);
                    }
                }
                self.hide_dirs.extend(dirs);
                self.incomplete = None;
            }
            Err(why) => self.incomplete = Some(why),
        }
        for list in [
            &mut self.hide_dirs,
            &mut self.hide_files,
            &mut self.tool_secrets,
        ] {
            list.sort();
            list.dedup();
        }
        self.scan = t0.elapsed();
    }

    /// The cache variables and their folders.
    pub fn cache_env(&self) -> Vec<(&'static str, PathBuf)> {
        CACHE_VARS
            .iter()
            .map(|(var, sub)| (*var, self.caches.join(sub)))
            .collect()
    }

    /// The home's dot-entries now, but the toolchains' own (read at every
    /// command, so one made mid-chat is hidden): (folders, files). A link
    /// is hidden as what it points to; a broken one is left. `mounts` (the
    /// mount table now) are folders, never looked at.
    pub fn dot_entries(&self, mounts: &[PathBuf]) -> (Vec<PathBuf>, Vec<PathBuf>) {
        let (mut dirs, mut files) = (Vec::new(), Vec::new());
        for e in fs::read_dir(&self.home).into_iter().flatten().flatten() {
            if !e.file_name().to_string_lossy().starts_with('.') {
                continue;
            }
            let path = e.path();
            // A toolchain itself (.rustup, .gitconfig) is shown by its own
            // bind; its parent (.cargo, .local, .config) is hidden first.
            if self.toolchains.contains(&path) || mounts.contains(&path) {
                continue;
            }
            match fs::metadata(&path) {
                Ok(m) if m.is_dir() => dirs.push(path),
                Ok(m) if m.is_file() => files.push(path),
                _ => {}
            }
        }
        (dirs, files)
    }
}

/// The mount points in `mounts` strictly under `home`.
pub fn mounts_under(home: &Path, mounts: &[PathBuf]) -> Vec<PathBuf> {
    mounts
        .iter()
        .filter(|m| m.starts_with(home) && m.as_path() != home)
        .cloned()
        .collect()
}

/// This workspace's cache folder under `root` (viy's state's
/// `sandbox-cache`): its name and a digest of its resolved path, as the
/// model's own repositories are named.
pub fn workspace_caches(root: &Path, workspace: &Path) -> PathBuf {
    let ws = fs::canonicalize(workspace).unwrap_or_else(|_| workspace.to_path_buf());
    let name = ws
        .file_name()
        .map_or_else(|| "root".into(), |n| n.to_string_lossy().into_owned());
    let digest = Sha256::digest(ws.as_os_str().as_encoded_bytes());
    let hex: String = digest[..6].iter().map(|b| format!("{b:02x}")).collect();
    root.join(format!("{name}-{hex}"))
}

/// What the walk has left to do.
struct Queue {
    dirs: Vec<(PathBuf, bool)>,
    busy: usize,
    files: Vec<PathBuf>,
    hidden: Vec<PathBuf>,
    over: bool,
}

/// The secret-named regular files and the [`HIDDEN_NAMES`] folders under
/// `roots` (each with whether it is a toolchain, where
/// [`TOOLCHAIN_SECRET_NAMES`] count too). Folders in `skip`, [`WALK_SKIP`]
/// names and links are not entered.
fn walk(
    roots: &[(PathBuf, bool)],
    skip: &HashSet<PathBuf>,
    stop: &AtomicBool,
) -> Result<(Vec<PathBuf>, Vec<PathBuf>), Incomplete> {
    let mut first = Vec::new();
    let mut files = Vec::new();
    for (root, tool) in roots {
        match fs::symlink_metadata(root) {
            Ok(m) if m.is_dir() => first.push((root.clone(), *tool)),
            Ok(m) if m.is_file() => {
                let name = root.file_name().map(|n| n.to_string_lossy().into_owned());
                if name.is_some_and(|n| secret(&n, *tool)) {
                    files.push(root.clone());
                }
            }
            _ => {}
        }
    }
    let queue = Mutex::new(Queue {
        dirs: first,
        busy: 0,
        files,
        hidden: Vec::new(),
        over: false,
    });
    let ready = Condvar::new();
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get().min(16));
    let lock = || queue.lock().unwrap_or_else(PoisonError::into_inner);
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| {
                loop {
                    let (dir, tool) = {
                        let mut q = lock();
                        loop {
                            if q.over || stop.load(Ordering::Relaxed) {
                                ready.notify_all();
                                return;
                            }
                            if let Some(d) = q.dirs.pop() {
                                q.busy += 1;
                                break d;
                            }
                            if q.busy == 0 {
                                ready.notify_all();
                                return;
                            }
                            q = ready.wait(q).unwrap_or_else(PoisonError::into_inner);
                        }
                    };
                    let (mut dirs, mut files, mut hidden) = (Vec::new(), Vec::new(), Vec::new());
                    for e in fs::read_dir(&dir).into_iter().flatten().flatten() {
                        let Ok(kind) = e.file_type() else {
                            continue;
                        };
                        let name = e.file_name();
                        let name = name.to_string_lossy();
                        let path = e.path();
                        if kind.is_dir() {
                            if HIDDEN_NAMES.contains(&name.as_ref()) {
                                hidden.push(path);
                            } else if !WALK_SKIP.contains(&name.as_ref()) && !skip.contains(&path) {
                                dirs.push((path, tool));
                            }
                        } else if kind.is_file() && secret(&name, tool) {
                            files.push(path);
                        }
                    }
                    let mut q = lock();
                    q.dirs.append(&mut dirs);
                    q.files.append(&mut files);
                    q.hidden.append(&mut hidden);
                    q.over |= q.files.len() > SECRET_LIMIT;
                    q.busy -= 1;
                    ready.notify_all();
                }
            });
        }
    });
    let q = queue.into_inner().unwrap_or_else(PoisonError::into_inner);
    if q.over {
        Err(Incomplete::TooManySecrets)
    } else if stop.load(Ordering::Relaxed) {
        Err(Incomplete::Stopped)
    } else {
        Ok((q.files, q.hidden))
    }
}

fn secret(name: &str, tool: bool) -> bool {
    is_secret_name(name) || (tool && TOOLCHAIN_SECRET_NAMES.contains(&name))
}

#[cfg(test)]
#[path = "view_tests.rs"]
mod tests;
