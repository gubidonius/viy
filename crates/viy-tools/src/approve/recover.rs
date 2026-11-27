//! Deletes git can undo (kb d197): a plain `rm` whose every target is
//! committed in a git repository with no change of its own, or is a build
//! output git ignores (`target/`, `node_modules/`...), asks nothing more than
//! any other command. What gets checked:
//!
//! - [`rm_targets`]: the command's targets, `None` unless it is nothing but
//!   plain `rm`s of literal paths and `cd <dir>`s (no glob, `~`, `$`,
//!   redirection, substitution, pipe, nor another command, which could make
//!   a target before the `rm`).
//! - [`recoverable_here`]: on this machine, with git on the real repository,
//!   which the model cannot write (its `.git` is read-only in the sandbox).
//! - [`recover_script`]: the same check as a shell script, for a lent server;
//!   the caller runs it in the server's bubblewrap box, read-only and
//!   without network, as the model can write a server repository's config
//!   and `git status` would run its filters or fsmonitor.
//!
//! A target is recoverable when it is gone already, when `git status
//! --ignored` lists nothing under it and git tracks something there (or it
//! is an empty folder), or when the one entry is the target itself, ignored,
//! named as a build output ([`REGENERABLE`]). An untracked, changed or
//! ignored file that is no build output (an `.env`) is not.

use std::fs;
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;
use std::process::Stdio;

use super::Op;
use super::pipe::basename;
use super::plain_pipeline;

/// Folders and files a build or an install makes again.
pub const REGENERABLE: &[&str] = &[
    "target",
    "node_modules",
    "dist",
    "build",
    "__pycache__",
    ".pytest_cache",
    ".mypy_cache",
    ".ruff_cache",
    ".tox",
    ".nox",
    ".next",
    ".nuxt",
    ".svelte-kit",
    ".parcel-cache",
    ".turbo",
    "coverage",
    ".gradle",
    ".venv",
    "venv",
];

/// What [`recover_script`] prints when every target is recoverable.
pub const RECOVERABLE_MARK: &str = "VIY_RECOVERABLE";

/// One `rm` target: the `cd` folder it is relative to (as written, joined
/// when there were several), and the path.
pub type Target = (Option<String>, String);

/// The `rm` targets of `cmd`, or `None` when something destructive in it is
/// not a plain `rm` of literal paths, or it has no `rm` at all.
pub fn rm_targets(cmd: &str) -> Option<Vec<Target>> {
    let p = plain_pipeline(cmd)?;
    if p.ops.iter().any(|o| matches!(o, Op::Pipe | Op::Or)) {
        return None;
    }
    let literal = |w: &str| !w.is_empty() && !w.contains(['*', '?', '[', '~', '$', '`']);
    let mut cd: Option<String> = None;
    let mut out = Vec::new();
    let mut any_rm = false;
    for seg in &p.segments {
        let prog = basename(&seg[0]);
        if prog == "cd" {
            let [_, dir] = seg.as_slice() else {
                return None;
            };
            if !literal(dir) {
                return None;
            }
            cd = Some(match cd {
                Some(c) if !dir.starts_with('/') => format!("{c}/{dir}"),
                _ => dir.clone(),
            });
            continue;
        }
        if prog == "rm" {
            any_rm = true;
            let mut options = true;
            for a in &seg[1..] {
                if options && a == "--" {
                    options = false;
                } else if options && a.starts_with('-') {
                } else if literal(a) {
                    out.push((cd.clone(), a.clone()));
                } else {
                    return None;
                }
            }
            continue;
        }
        // Anything else could make a target first (`mv a.txt x && rm -f
        // x`), which the check would then find gone, so recoverable.
        return None;
    }
    (any_rm && !out.is_empty()).then_some(out)
}

/// Whether every target is recoverable on this machine, `start` the folder
/// the command starts in.
pub fn recoverable_here(start: &Path, targets: &[Target]) -> bool {
    targets.iter().all(|(cd, t)| {
        let base = match cd {
            Some(d) => start.join(d),
            None => start.to_path_buf(),
        };
        local_recoverable(&base.join(t))
    })
}

fn local_recoverable(path: &Path) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        // Nothing there: nothing is lost.
        return true;
    };
    let is_dir = meta.is_dir();
    let dir: PathBuf = if is_dir {
        path.to_path_buf()
    } else {
        match path.parent() {
            Some(p) => p.to_path_buf(),
            None => return false,
        }
    };
    let Some(top) = git(&dir, &["rev-parse", "--show-toplevel"]) else {
        return false;
    };
    let top = PathBuf::from(top.trim_end());
    let Some(abs) = fs::canonicalize(&dir).ok().map(|d| {
        if is_dir {
            d
        } else {
            d.join(path.file_name().unwrap_or_default())
        }
    }) else {
        return false;
    };
    let target = abs.to_string_lossy().into_owned();
    let Some(status) = git(
        &top,
        &["status", "--porcelain=v1", "--ignored", "-z", "--", &target],
    ) else {
        return false;
    };
    let entries: Vec<&str> = status.split('\0').filter(|e| !e.is_empty()).collect();
    if entries.is_empty() {
        let tracked = git(&top, &["ls-files", "-z", "--", &target]).is_some_and(|s| !s.is_empty());
        let empty_dir = is_dir && fs::read_dir(path).is_ok_and(|mut d| d.next().is_none());
        return tracked || empty_dir;
    }
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    entries.len() == 1
        && entries[0].starts_with("!! ")
        && (REGENERABLE.contains(&name.as_str()) || name.ends_with(".pyc"))
}

/// git in `dir` with fsmonitor off and no optional locks: its stdout, or
/// `None` when it failed.
fn git(dir: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .arg("-c")
        .arg("core.fsmonitor=")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The check as a POSIX shell script for a lent server: it starts in
/// `$HOME` (where a full server's command starts) and prints
/// [`RECOVERABLE_MARK`] when every target is recoverable.
pub fn recover_script(targets: &[Target]) -> String {
    let q =
        |s: &str| shlex::try_quote(s).map_or_else(|_| "''".into(), std::borrow::Cow::into_owned);
    let regenerable = REGENERABLE.join("|");
    let mut lines = vec![
        "g() { git -c core.fsmonitor= \"$@\"; }".to_string(),
        "r() {".into(),
        "  cd \"$HOME\" || return 1".into(),
        "  if [ -n \"$1\" ]; then cd -- \"$1\" 2>/dev/null || return 1; fi".into(),
        "  p=$2".into(),
        "  [ -e \"$p\" ] || [ -L \"$p\" ] || return 0".into(),
        "  if [ -d \"$p\" ] && [ ! -L \"$p\" ]; then d=$p; else d=$(dirname -- \"$p\"); fi".into(),
        "  top=$(g -C \"$d\" rev-parse --show-toplevel 2>/dev/null) || return 1".into(),
        "  if [ -d \"$p\" ] && [ ! -L \"$p\" ]; then a=$(cd -- \"$p\" && pwd -P);".into(),
        "  else a=$(cd -- \"$d\" && pwd -P)/$(basename -- \"$p\"); fi".into(),
        "  s=$(GIT_OPTIONAL_LOCKS=0 g -C \"$top\" status --porcelain=v1 --ignored -- \"$a\" 2>/dev/null) || return 1"
            .into(),
        "  if [ -z \"$s\" ]; then".into(),
        "    [ -n \"$(g -C \"$top\" ls-files -- \"$a\" 2>/dev/null)\" ] && return 0".into(),
        "    [ -d \"$p\" ] && [ -z \"$(ls -A -- \"$p\")\" ] && return 0".into(),
        "    return 1".into(),
        "  fi".into(),
        "  [ \"$(printf '%s\\n' \"$s\" | wc -l)\" -eq 1 ] || return 1".into(),
        "  case \"$s\" in '!! '*) ;; *) return 1;; esac".into(),
        format!("  case \"$(basename -- \"$p\")\" in {regenerable}|*.pyc) return 0;; esac"),
        "  return 1".into(),
        "}".into(),
    ];
    let calls: Vec<String> = targets
        .iter()
        .map(|(cd, t)| format!("( r {} {} )", q(cd.as_deref().unwrap_or("")), q(t)))
        .collect();
    lines.push(format!("{} && echo {RECOVERABLE_MARK}", calls.join(" && ")));
    lines.join("\n")
}

#[cfg(test)]
#[path = "recover_tests.rs"]
mod tests;
