//! Plain commands, the "always" prefixes and the rules file (rpctl
//! approve.py `plain_pipeline`, `prefix_for`, `load_rules`, `add_rule`,
//! `rules_allow_net`).
//!
//! A command is plain, and so eligible for rule matching, when it is nothing
//! but words, quotes and the four list and pipe operators; anything else
//! (expansions, globs, redirects, subshells, backgrounding, newlines) makes
//! it opaque.

use std::fs;
use std::io;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use super::pipe::basename;
use super::pipe::is_python;

/// Never offered as an "always" prefix: allowing `python` allows
/// `python -c <anything>`. rpctl's list plus viy (kb d014).
pub const NO_PREFIX: [&str; 41] = [
    "bash", "sh", "zsh", "dash", "env", "sudo", "xargs", "find", "make", "python", "python3",
    "node", "npx", "perl", "ruby", "php", "deno", "bun", "eval", "exec", "timeout", "nohup",
    "nice", "time", "watch", "uv", "uvx", "pipx", "curl", "wget", "git", "docker", "podman", "rp",
    "tok", "ssh", "scp", "rsync", "nc", "socat", "viy",
];

/// The operator between two segments of a plain command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    And,
    Or,
    Seq,
    Pipe,
}

/// A plain command split into argv lists and the operators between them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pipeline {
    pub segments: Vec<Vec<String>>,
    pub ops: Vec<Op>,
}

fn plain_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || "_./=:,@%+-'\" &|;".contains(c)
}

enum Tok {
    Word(String),
    Punct(String),
}

/// The tokens of a plain command: words (quotes removed) and runs of `&`,
/// `|`, `;`. `None` for an unclosed quote or a word that is empty or
/// nothing but quoted operator characters.
fn tokens(cmd: &str) -> Option<Vec<Tok>> {
    let mut out = Vec::new();
    let mut chars = cmd.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c == ' ' {
            chars.next();
        } else if "&|;".contains(c) {
            let mut run = String::new();
            while let Some(&p) = chars.peek().filter(|p| "&|;".contains(**p)) {
                run.push(p);
                chars.next();
            }
            out.push(Tok::Punct(run));
        } else {
            let mut word = String::new();
            let mut quoted_only = true;
            while let Some(&c) = chars.peek() {
                if c == ' ' || "&|;".contains(c) {
                    break;
                }
                chars.next();
                if c == '\'' || c == '"' {
                    loop {
                        match chars.next() {
                            None => return None,
                            Some(q) if q == c => break,
                            Some(q) => word.push(q),
                        }
                    }
                } else {
                    quoted_only = false;
                    word.push(c);
                }
            }
            // rpctl calls an empty word (`''`) opaque, and reads a quoted
            // `'&&'` as the operator; viy calls both opaque.
            if quoted_only && word.chars().all(|c| "&|;".contains(c)) {
                return None;
            }
            out.push(Tok::Word(word));
        }
    }
    Some(out)
}

/// `cmd` split into argv lists and the operators between them, or `None`
/// if it is opaque.
pub fn plain_pipeline(cmd: &str) -> Option<Pipeline> {
    if cmd.is_empty() || !cmd.chars().all(plain_char) {
        return None;
    }
    let mut segments = Vec::new();
    let mut ops = Vec::new();
    let mut cur: Vec<String> = Vec::new();
    for t in tokens(cmd)? {
        match t {
            Tok::Word(w) => cur.push(w),
            Tok::Punct(p) => {
                let op = match p.as_str() {
                    "&&" => Op::And,
                    "||" => Op::Or,
                    ";" => Op::Seq,
                    "|" => Op::Pipe,
                    _ => return None, // &, |&, ;; and friends
                };
                if cur.is_empty() {
                    return None;
                }
                segments.push(std::mem::take(&mut cur));
                ops.push(op);
            }
        }
    }
    if cur.is_empty() {
        return None;
    }
    segments.push(cur);
    Some(Pipeline { segments, ops })
}

/// A plain command's argv lists, or `None` if it is opaque.
pub fn plain_segments(cmd: &str) -> Option<Vec<Vec<String>>> {
    plain_pipeline(cmd).map(|p| p.segments)
}

/// The prefix "always" would save for argv: the program plus its
/// subcommand (`pip install`). `None` when a prefix would allow too much.
pub fn prefix_for(argv: &[String]) -> Option<Vec<String>> {
    let first = argv.first()?;
    let prog = basename(first);
    if NO_PREFIX.contains(&prog) || is_python_versioned(prog) {
        return None;
    }
    // A bare program would allow all of its subcommands (npm exec, cargo
    // run), so a rule always names one: `npm -g i` gets no rule.
    let sub = argv.get(1).filter(|s| !s.starts_with('-'))?;
    Some(vec![first.clone(), sub.clone()])
}

/// `python\d[\d.]*`: python3, python3.12.
fn is_python_versioned(prog: &str) -> bool {
    prog.strip_prefix("python")
        .and_then(|rest| rest.chars().next())
        .is_some_and(char::is_numeric)
        && is_python(prog)
}

// ------------------------------------------------------------------- rules

/// A rule's first word: network without review (rp's).
pub const NET_ALLOW: &str = "net-allow";
/// A rule's first word: outside the sandbox without a question, while the
/// chat holds no untrusted text (kb d195).
pub const UNSANDBOXED_ALLOW: &str = "unsandboxed-allow";

/// The header a new rules file starts with.
const RULES_HEADER: &str = "# viy chat approval rules. Only you edit this file; the model's\n\
# tools cannot reach it. One rule per line:\n\
#   net-allow <program> [subcommand]   network without review\n\
#   unsandboxed-allow <program> <subcommand>   outside the sandbox without asking,\n\
#       unless the chat holds untrusted text or the command runs a file the model changed\n";

/// Programs "always" never saves a rule for to run outside the sandbox,
/// besides [`NO_PREFIX`]'s (kb d195, WP 9.54's review): `rm`; build, test
/// and package tools, which run code from the project the model writes
/// (build.rs, tests, package.json scripts, setup.py, conftest.py), so a rule
/// for one would run that code unasked, and d149's check sees only the
/// command's own words; wrappers, which run whatever follows them; and the
/// programs besides ssh, scp and rsync that log in or copy over SSH or
/// change the agent, since an escalated command has the user's ssh agent
/// (kb d201): each such command is asked.
pub const NO_UNSANDBOXED_PROGRAMS: [&str; 74] = [
    "rm",
    "cargo",
    "rustc",
    "go",
    "npm",
    "pnpm",
    "yarn",
    "corepack",
    "pip",
    "pip3",
    "pytest",
    "py.test",
    "tox",
    "nox",
    "poetry",
    "pipenv",
    "hatch",
    "pdm",
    "conda",
    "mamba",
    "mvn",
    "mvnw",
    "gradle",
    "gradlew",
    "ant",
    "sbt",
    "lein",
    "clojure",
    "cmake",
    "ninja",
    "meson",
    "bazel",
    "bazelisk",
    "buck2",
    "just",
    "task",
    "rake",
    "bundle",
    "gem",
    "composer",
    "dotnet",
    "swift",
    "mix",
    "stack",
    "cabal",
    "zig",
    "dune",
    "opam",
    "command",
    "builtin",
    "busybox",
    "stdbuf",
    "setsid",
    "ionice",
    "chrt",
    "taskset",
    "flock",
    "doas",
    "pkexec",
    "su",
    "systemd-run",
    "script",
    "sftp",
    "sshfs",
    "ssh-copy-id",
    "ssh-add",
    "sshpass",
    "autossh",
    "mosh",
    "ansible",
    "ansible-playbook",
    "ansible-pull",
    "hg",
    "svn",
];

/// More wrappers "always" never saves a rule for: tracers, debuggers and
/// jails run the program after them.
pub const NO_UNSANDBOXED_WRAPPERS: [&str; 13] = [
    "strace", "ltrace", "gdb", "lldb", "valgrind", "unbuffer", "firejail", "bwrap", "chroot",
    "nsenter", "unshare", "runuser", "sg",
];

/// The `net-allow` prefixes in a rules file's text, as lists of words.
/// Lines whose words cannot be split, and prefixes `prefix_for` would not
/// offer, are skipped. So is a line holding `#`: the `shlex` crate reads a
/// word starting with one as a comment, which would leave a shorter, wider
/// rule than rpctl reads.
pub fn parse_rules(text: &str) -> Vec<Vec<String>> {
    parse_rules_for(text, NET_ALLOW)
}

/// [`parse_rules`] for rules starting with `verb`.
pub fn parse_rules_for(text: &str, verb_wanted: &str) -> Vec<Vec<String>> {
    text.lines()
        .filter_map(|line| {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                return None;
            }
            let (verb, rest) = line.split_once(' ').unwrap_or((line, ""));
            if verb != verb_wanted || rest.contains('#') {
                return None;
            }
            shlex::split(rest).filter(|w| {
                !w.is_empty()
                    && prefix_for(w).is_some()
                    && (verb_wanted != UNSANDBOXED_ALLOW || unsandboxed_prefix_ok(w))
            })
        })
        .collect()
}

/// The rules in `path`; none when it cannot be read.
pub fn load_rules(path: &Path) -> Vec<Vec<String>> {
    load_rules_for(path, NET_ALLOW)
}

/// [`load_rules`] for rules starting with `verb`.
pub fn load_rules_for(path: &Path, verb: &str) -> Vec<Vec<String>> {
    fs::read_to_string(path)
        .map(|t| parse_rules_for(&t, verb))
        .unwrap_or_default()
}

/// Appends `net-allow <words>` to `path`, creating it (mode 0600) with a
/// header first.
pub fn add_rule(path: &Path, words: &[String]) -> io::Result<()> {
    add_rule_as(path, NET_ALLOW, words)
}

/// [`add_rule`] with `verb` as the rule's first word.
pub fn add_rule_as(path: &Path, verb: &str, words: &[String]) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let line = shlex::try_join(words.iter().map(String::as_str))
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
    let mut f = fs::OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .open(path)?;
    let mut text = String::new();
    if f.metadata()?.len() == 0 {
        text.push_str(RULES_HEADER);
    }
    text.push_str(&format!("{verb} {line}\n"));
    f.write_all(text.as_bytes())
}

/// The prefixes "always" may save for `cmd` run outside the sandbox (kb
/// d195): the model's `proposed` one when it is a prefix of every segment
/// and one [`prefix_for`] would offer, else each segment's own; `None` when
/// the command is not plain (redirection, substitution, a heredoc), is
/// destructive, or a prefix would be banned ([`NO_PREFIX`],
/// [`NO_UNSANDBOXED_PREFIX`]).
pub fn unsandboxed_prefixes(cmd: &str, proposed: Option<&[String]>) -> Option<Vec<Vec<String>>> {
    if super::destructive_reason(cmd, None).is_some() {
        return None;
    }
    let segments = plain_segments(cmd)?;
    let allowed = |p: &[String]| unsandboxed_prefix_ok(p);
    if let Some(p) = proposed.filter(|p| allowed(p))
        && segments.iter().all(|s| s.starts_with(p))
    {
        return Some(vec![p.to_vec()]);
    }
    let mut out: Vec<Vec<String>> = Vec::new();
    for seg in &segments {
        let p = prefix_for(seg).filter(|p| allowed(p))?;
        if !out.contains(&p) {
            out.push(p);
        }
    }
    Some(out)
}

/// Whether `p` may be an `unsandboxed-allow` rule: a program and a
/// subcommand [`prefix_for`] would offer, the program not an assignment
/// (`X=1 bash`) nor one of [`NO_UNSANDBOXED_PROGRAMS`] or
/// [`NO_UNSANDBOXED_WRAPPERS`].
pub fn unsandboxed_prefix_ok(p: &[String]) -> bool {
    let Some(first) = p.first() else {
        return false;
    };
    let prog = basename(first);
    p.len() >= 2
        && prefix_for(p).is_some()
        && !first.contains('=')
        && !NO_UNSANDBOXED_PROGRAMS.contains(&prog)
        && !NO_UNSANDBOXED_WRAPPERS.contains(&prog)
}

/// Whether "yes for this chat" may cover `cmd` (kb d198), as far as its
/// words tell: a plain command of programs named by a path (`./e2e.sh`,
/// `proxy/tools/run`) joined by `&&`, after at most one `cd` to an absolute
/// folder, no variable assignment, and at least one such program. No bare program name: a shell, interpreter,
/// build, test, package or network tool runs code named elsewhere. The
/// caller checks that the scripts lie where the walk for changes looks.
pub fn this_chat_ok(cmd: &str) -> bool {
    let Some(p) = plain_pipeline(cmd) else {
        return false;
    };
    // Only `&&`: with `||` or `;` the script that runs could be another
    // than the one the caller checked.
    if p.ops.iter().any(|o| *o != Op::And) {
        return false;
    }
    let mut programs = 0;
    for (i, seg) in p.segments.iter().enumerate() {
        let Some(first) = seg.first() else {
            return false;
        };
        if first == "cd" {
            // One, first, to an absolute folder: no CDPATH, `-` or `..`.
            let [_, dir] = seg.as_slice() else {
                return false;
            };
            let plain = dir.starts_with('/') && !dir.split('/').any(|c| c == "." || c == "..");
            if i != 0 || !plain {
                return false;
            }
            continue;
        }
        if !first.contains('/') || first.contains('=') {
            return false;
        }
        programs += 1;
    }
    programs > 0
}

/// Whether every segment of a plain command starts with an allowed prefix.
pub fn rules_allow_net(cmd: &str, rules: &[Vec<String>]) -> bool {
    let Some(segments) = plain_segments(cmd) else {
        return false;
    };
    !rules.is_empty()
        && segments
            .iter()
            .all(|seg| rules.iter().any(|r| seg.starts_with(r)))
}
