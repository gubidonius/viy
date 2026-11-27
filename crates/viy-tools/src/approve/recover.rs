//! Deletes git can undo (kb d197): a plain `rm` whose every target is
//! committed in a git repository with no change of its own, or is a build
//! output git ignores (`target/`, `node_modules/`...), asks nothing more than
//! any other command. What gets checked:
//!
//! - [`rm_targets`]: the command's targets, `None` unless it is nothing but
//!   `rm`s of literal paths, after at most one `cd` to an absolute folder
//!   and `&&` (no glob, `~`, `$`, `..`, redirection, substitution, pipe, nor
//!   another command, which could make a target before the `rm`).
//! - [`recover_script`]: the check, a shell script run on this machine by
//!   [`recoverable_here`] or on a lent server in its bubblewrap box.
//!
//! git compares each target with `HEAD` through an index of its own, read
//! from `HEAD` (so neither the index's flags nor its stat data, which a
//! command can forge, count), listing untracked and ignored files whatever
//! the repository's settings. A target is recoverable when that lists
//! nothing under it and `HEAD` holds something there (or it is an empty
//! folder), or when the one entry is the target itself, ignored, named as a
//! build output ([`REGENERABLE`]) on this machine. It is not when it is the repository's
//! top folder, under a `.git`, holds a `.git` or a submodule, or is in a repository whose git
//! settings define a filter other than git-lfs's own (a filter decides what
//! git compares). On this machine git runs only in a repository whose
//! `.git`, and every file its settings come from, the model neither made
//! nor changed ([`recoverable_here`]); a target already gone, and still
//! gone when the script looks, is recoverable. On a server git runs in the
//! box, read-only and offline, as the model can write a repository there,
//! and a target the box does not show is not: nothing gone, nothing the box
//! mounted at or under it (a hidden folder's tmpfs, a secret's /dev/null),
//! nothing in a tmpfs.

use std::fs;
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;
use std::process::Stdio;

use super::Op;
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

/// `rm`'s long options that leave what it removes as named.
const RM_OPTIONS: &[&str] = &[
    "--recursive",
    "--force",
    "--dir",
    "--verbose",
    "--one-file-system",
    "--preserve-root",
    "--interactive=never",
];

/// What [`recover_script`] prints when every target is recoverable.
pub const RECOVERABLE_MARK: &str = "VIY_RECOVERABLE";

/// One `rm` target: the folder the command `cd`s into first, if any, and
/// the path.
pub type Target = (Option<String>, String);

/// The `rm` targets of `cmd`, or `None` unless it is nothing but `rm`s of
/// literal paths joined by `&&` or `;`, after at most one `cd` to an
/// absolute folder followed by `&&` (so a `cd` that fails runs nothing,
/// and `CDPATH` and `..` cannot send it elsewhere than the check looked).
/// `rm` and `cd` are the bare words (or `/bin/rm`, `/usr/bin/rm`), not a
/// script of that name.
pub fn rm_targets(cmd: &str) -> Option<Vec<Target>> {
    let p = plain_pipeline(cmd)?;
    if p.ops.iter().any(|o| matches!(o, Op::Pipe | Op::Or)) {
        return None;
    }
    let literal = |w: &str| {
        !w.is_empty()
            && !w.contains(['*', '?', '[', '~', '$', '`'])
            && !w.split('/').any(|c| c == "..")
    };
    let mut cd: Option<String> = None;
    let mut out = Vec::new();
    for (i, seg) in p.segments.iter().enumerate() {
        let word = seg[0].as_str();
        if i == 0 && word == "cd" {
            let [_, dir] = seg.as_slice() else {
                return None;
            };
            let plain_dir = dir.starts_with('/') && !dir.split('/').any(|c| c == ".");
            // Every operator `&&`: after a `;` a `cd` that fails here or
            // only in the sandbox (a place it hides) would leave the `rm`s
            // in the workspace.
            if !literal(dir) || !plain_dir || p.ops.iter().any(|o| *o != Op::And) {
                return None;
            }
            cd = Some(dir.clone());
            continue;
        }
        if !matches!(word, "rm" | "/bin/rm" | "/usr/bin/rm") {
            // Anything else could make a target first (`mv a.txt x && rm
            // -f x`), or be a script named `rm` or `cd`.
            return None;
        }
        let mut options = true;
        for a in &seg[1..] {
            if options && a == "--" {
                options = false;
            } else if options && a.starts_with('-') {
                // Only options that change nothing about what is removed
                // (`--files0-from` would add targets).
                if !RM_OPTIONS.contains(&a.as_str())
                    && !(a.len() > 1
                        && !a.starts_with("--")
                        && a[1..].chars().all(|c| "rRfdvI".contains(c)))
                {
                    return None;
                }
            } else if literal(a) {
                out.push((cd.clone(), a.clone()));
            } else {
                return None;
            }
        }
    }
    (!out.is_empty()).then_some(out)
}

/// Whether every target is recoverable on this machine, `start` the folder
/// the command starts in; `model_wrote` says whether a path was made or
/// changed while the model was at work.
pub fn recoverable_here(
    start: &Path,
    targets: &[Target],
    model_wrote: &dyn Fn(&Path) -> bool,
) -> bool {
    let mut tops = Vec::new();
    for (cd, t) in targets {
        let base = match cd {
            Some(d) => start.join(d),
            None => start.to_path_buf(),
        };
        if !base.is_dir() {
            return false;
        }
        let path = base.join(t);
        if fs::symlink_metadata(&path).is_err() {
            // Gone: the script checks it is still gone.
            tops.push(None);
            continue;
        }
        let Some(top) = trusted_top(&path, model_wrote) else {
            return false;
        };
        tops.push(Some(top));
    }
    let script = recover_script(targets, Some((start, &tops)));
    Command::new("timeout")
        .args(["20", "sh", "-c", &script])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .is_ok_and(|o| {
            o.status.success() && String::from_utf8_lossy(&o.stdout).contains(RECOVERABLE_MARK)
        })
}

/// The top folder of the repository `path` is in, found as git finds it,
/// when git there runs only what the user set up: its `.git` is a folder
/// (not a worktree's or a submodule's file) that, with its config, the
/// model neither made nor changed. A repository the model made could hold
/// a filter of its own, which `git status` runs, or lie about what it
/// holds.
fn trusted_top(path: &Path, model_wrote: &dyn Fn(&Path) -> bool) -> Option<PathBuf> {
    let meta = fs::symlink_metadata(path).ok()?;
    let from = if meta.is_dir() {
        path.to_path_buf()
    } else {
        path.parent()?.to_path_buf()
    };
    let mut dir = fs::canonicalize(from).ok()?;
    loop {
        let git = dir.join(".git");
        if let Ok(m) = fs::symlink_metadata(&git) {
            let made = model_wrote(&git) || model_wrote(&git.join("config"));
            return (m.is_dir() && !made && config_trusted(&dir, model_wrote)).then_some(dir);
        }
        if !dir.pop() {
            return None;
        }
    }
}

/// Whether every file git reads its settings from in the repository at
/// `top` (the user's, the system's, the repository's and what they
/// include) was neither made nor changed while the model was at work. A
/// file the model wrote (an included `../.gitconfig` in the workspace)
/// could name a filter `git status` runs. Reading settings runs nothing.
fn config_trusted(top: &Path, model_wrote: &dyn Fn(&Path) -> bool) -> bool {
    let Ok(out) = Command::new("git")
        .arg("-C")
        .arg(top)
        .args(["config", "--list", "--show-origin", "-z", "--name-only"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    else {
        return false;
    };
    if !out.status.success() {
        return false;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    text.split('\0')
        .step_by(2)
        .filter(|o| !o.is_empty())
        .all(|origin| {
            if origin.starts_with("command line:") {
                // GIT_CONFIG_PARAMETERS: viy's own environment, the user's.
                return true;
            }
            origin.strip_prefix("file:").is_some_and(|f| {
                let f = Path::new(f);
                let f = if f.is_absolute() {
                    f.to_path_buf()
                } else {
                    top.join(f)
                };
                fs::canonicalize(&f).is_ok_and(|f| !model_wrote(&f))
            })
        })
}

/// The check as a POSIX shell script; it prints [`RECOVERABLE_MARK`] when
/// every target is recoverable. `here`: on this machine, the folder the
/// command starts in and, per target, the top of the repository git must
/// find (`None` for one already gone, which is recoverable); without it,
/// on a server, from `$HOME` (where a full server's command starts), and a
/// target not there is not recoverable.
pub fn recover_script(targets: &[Target], here: Option<(&Path, &[Option<PathBuf>])>) -> String {
    // A word that cannot be quoted (a NUL) fails the whole check.
    let unquotable = targets.iter().any(|(cd, t)| {
        [cd.as_deref().unwrap_or(""), t]
            .iter()
            .any(|w| shlex::try_quote(w).is_err())
    });
    if unquotable {
        return "exit 1".into();
    }
    let q =
        |s: &str| shlex::try_quote(s).map_or_else(|_| "''".into(), std::borrow::Cow::into_owned);
    let regenerable = REGENERABLE.join("|");
    let start = match here {
        Some((start, _)) => q(&start.to_string_lossy()),
        None => "\"$HOME\"".to_string(),
    };
    let lfs = [
        "filter.lfs.clean git-lfs clean -- %f",
        "filter.lfs.smudge git-lfs smudge -- %f",
        "filter.lfs.process git-lfs filter-process",
        "filter.lfs.required true",
    ]
    .iter()
    .map(|l| format!("-e {}", q(l)))
    .collect::<Vec<_>>()
    .join(" ");
    let mut lines = vec![
        "unset CDPATH".to_string(),
        format!("S={start}"),
        "ix=$(mktemp -d) || exit 1".to_string(),
        "trap 'rm -rf \"$ix\"' EXIT".into(),
        "g() { GIT_INDEX_FILE=\"$ix/index\" GIT_LITERAL_PATHSPECS=1 GIT_OPTIONAL_LOCKS=0 git -c core.fsmonitor= -c core.hooksPath=/dev/null \"$@\"; }".into(),
        "r() {".into(),
        "  cd -- \"$S\" || return 1".into(),
        "  if [ -n \"$1\" ]; then cd -- \"$1\" 2>/dev/null || return 1; fi".into(),
        "  p=$2".into(),
        // $3: "-" a target found gone here, which must still be; a path,
        // the top of the repository git must find here; empty on a server,
        // where a target the box does not show is not recoverable.
        "  if [ \"$3\" = - ]; then [ -e \"$p\" ] || [ -L \"$p\" ] || return 0; return 1; fi".into(),
        "  [ -e \"$p\" ] || [ -L \"$p\" ] || return 1".into(),
        "  if [ -d \"$p\" ] && [ ! -L \"$p\" ]; then dir=1; d=$p; else dir=; d=$(dirname -- \"$p\"); fi".into(),
        "  top=$(cd -- \"$d\" && g rev-parse --show-toplevel 2>/dev/null) || return 1".into(),
        "  if [ -n \"$3\" ] && [ \"$top\" != \"$3\" ]; then return 1; fi".into(),
        "  if [ -n \"$dir\" ]; then a=$(cd -- \"$p\" && pwd -P) || return 1;".into(),
        "  else a=$(cd -- \"$d\" && pwd -P) || return 1; a=$a/$(basename -- \"$p\"); fi".into(),
        "  [ \"$a\" != \"$top\" ] || return 1".into(),
        "  case \"$a\" in \"$top\"/*) ;; *) return 1;; esac".into(),
        "  case \"$a/\" in */.git/*) return 1;; esac".into(),
        // git status never lists a `.git`: a clone inside a tracked folder
        // would go with it unseen.
        "  if [ -n \"$dir\" ]; then x=$(find \"$p\" -name .git -print -quit 2>/dev/null) || return 1; [ -z \"$x\" ] || return 1; fi".into(),
        // On a server: nothing the box mounted (a hidden folder's tmpfs, a
        // hidden file's /dev/null) at or under the target, nor the target
        // in a tmpfs.
        "  if [ -z \"$3\" ]; then".into(),
        "    [ -r /proc/self/mounts ] || return 1".into(),
        "    while read -r _ m t _; do".into(),
        "      case \"$m\" in *\\\\*) return 1;; \"$a\"|\"$a\"/*) return 1;; esac".into(),
        "      if [ \"$t\" = tmpfs ]; then case \"$a\" in \"$m\"/*) return 1;; esac; fi".into(),
        "    done < /proc/self/mounts".into(),
        "  fi".into(),
        format!("  g -C \"$top\" config --get-regexp '^filter\\.' 2>/dev/null | grep -v -x -F {lfs} | grep -q . && return 1"),
        "  rm -f \"$ix/index\"".into(),
        "  g -C \"$top\" read-tree HEAD 2>/dev/null || return 1".into(),
        "  g -C \"$top\" ls-files --stage -- \"$a\" | grep -q '^160000' && return 1".into(),
        "  s=$(g -C \"$top\" status --porcelain=v1 --untracked-files=normal --ignored=traditional -- \"$a\" 2>/dev/null) || return 1".into(),
        "  if [ -z \"$s\" ]; then".into(),
        "    [ -n \"$(g -C \"$top\" ls-files -- \"$a\" 2>/dev/null)\" ] && return 0".into(),
        "    [ -n \"$dir\" ] && [ -z \"$(ls -A -- \"$p\")\" ] && return 0".into(),
        "    return 1".into(),
        "  fi".into(),
        "  rel=${a#\"$top\"/}".into(),
        "  if [ -n \"$dir\" ]; then want=\"!! $rel/\"; else want=\"!! $rel\"; fi".into(),
        "  [ \"$s\" = \"$want\" ] || return 1".into(),
        // A build output only here: on a server the model could have moved
        // data into it with a command rated low.
        "  [ -n \"$3\" ] || return 1".into(),
        format!("  case \"${{rel##*/}}\" in {regenerable}|*.pyc) return 0;; esac"),
        "  return 1".into(),
        "}".into(),
    ];
    let tops = here.map(|(_, t)| t);
    let calls: Vec<String> = targets
        .iter()
        .enumerate()
        .map(|(i, (cd, t))| {
            let top = match tops.map(|t| t.get(i).cloned().flatten()) {
                Some(Some(top)) => top.to_string_lossy().into_owned(),
                Some(None) => "-".into(),
                None => String::new(),
            };
            format!(
                "( r {} {} {} )",
                q(cd.as_deref().unwrap_or("")),
                q(t),
                q(&top)
            )
        })
        .collect();
    lines.push(format!("{} && echo {RECOVERABLE_MARK}", calls.join(" && ")));
    lines.join("\n")
}

#[cfg(test)]
#[path = "recover_tests.rs"]
mod tests;
