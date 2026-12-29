//! A Claude profile's home (`CLAUDE_CONFIG_DIR`, kb d205), where Claude
//! Code keeps its sign-in and nothing of the chat's, and the folder the
//! route runs it in ([`Run`]).

use std::ffi::OsString;
use std::io;
use std::os::unix::fs::DirBuilderExt as _;
use std::os::unix::fs::MetadataExt as _;
use std::path::Path;
use std::path::PathBuf;
use std::process::Stdio;

use chrono::DateTime;
use chrono::Utc;
use serde_json::Value;

/// The MCP server's name, which Claude Code puts in the tool names it
/// sends (`mcp__local__run_shell`, kb f213): neutral, naming neither the
/// user nor the chat.
pub const SERVER: &str = "local";

/// What Claude Code is given of the user's environment besides `PATH`:
/// how to reach the network and trust its certificates. Nothing that picks
/// a credential, a provider or an endpoint (`ANTHROPIC_*`,
/// `CLAUDE_CODE_OAUTH_TOKEN`, `CLAUDE_CODE_USE_*`): the route answers with
/// the profile's claude.ai sign-in or not at all (kb d206).
const PASSED_ENV: &[&str] = &[
    "HTTPS_PROXY",
    "HTTP_PROXY",
    "ALL_PROXY",
    "NO_PROXY",
    "https_proxy",
    "http_proxy",
    "all_proxy",
    "no_proxy",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "NODE_EXTRA_CA_CERTS",
];

/// Claude Code's own switches for what it would add to the chat: no
/// compaction of its own (the chat compacts), no CLAUDE.md or memory, no
/// telemetry, update checks, error reports or surveys; and a tool call
/// that waits as long as the chat does (the user may take hours to
/// approve a command), at Claude Code's maximum (2^31-1 ms) where its
/// default is 1e8 ms, and without its idle check, which would end a call
/// that says nothing for 30 minutes (kb f237).
const SWITCHES: &[(&str, &str)] = &[
    ("MCP_TOOL_TIMEOUT", "2147483647"),
    ("CLAUDE_CODE_MCP_TOOL_IDLE_TIMEOUT", "0"),
    ("DISABLE_AUTO_COMPACT", "1"),
    ("CLAUDE_CODE_DISABLE_CLAUDE_MDS", "1"),
    ("CLAUDE_CODE_DISABLE_AUTO_MEMORY", "1"),
    ("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1"),
    ("DISABLE_TELEMETRY", "1"),
    ("DISABLE_ERROR_REPORTING", "1"),
    ("DISABLE_AUTOUPDATER", "1"),
    ("CLAUDE_CODE_DISABLE_FEEDBACK_SURVEY", "1"),
];

/// Where a Claude profile lives, and which `claude` runs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Home {
    pub dir: PathBuf,
    /// CLAUDE_BIN: a path, or a name looked up on `PATH`.
    pub bin: PathBuf,
}

impl Home {
    pub fn new(dir: impl Into<PathBuf>, bin: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            bin: bin.into(),
        }
    }

    /// The home, private to the user.
    pub fn prepare(&self) -> io::Result<()> {
        private_dir(&self.dir)
    }

    /// Claude Code with this home and nothing else of the user's: the
    /// environment cleared down to `PATH`, the network settings and
    /// [`SWITCHES`], working in `cwd`. It dies with the chat.
    pub fn command(&self, cwd: &Path) -> tokio::process::Command {
        let mut cmd = tokio::process::Command::new(&self.bin);
        cmd.env_clear();
        for (name, value) in self.env() {
            cmd.env(name, value);
        }
        cmd.current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        cmd
    }

    fn env(&self) -> Vec<(OsString, OsString)> {
        let mut env = Vec::new();
        for name in std::iter::once(&"PATH").chain(PASSED_ENV) {
            if let Some(value) = std::env::var_os(name) {
                env.push((name.into(), value));
            }
        }
        env.push(("HOME".into(), self.dir.clone().into()));
        env.push(("CLAUDE_CONFIG_DIR".into(), self.dir.clone().into()));
        env.push(("LANG".into(), "C.UTF-8".into()));
        env.push(("NO_COLOR".into(), "1".into()));
        for (name, value) in SWITCHES {
            env.push((name.into(), value.into()));
        }
        env
    }

    /// `claude auth status --json` as the route would run it.
    pub fn status(&self, cwd: &Path) -> tokio::process::Command {
        let mut cmd = self.command(cwd);
        cmd.args(["auth", "status", "--json"]).stdin(Stdio::null());
        cmd
    }

    /// `claude <args>` for the user at the terminal (`viy profile add`):
    /// their environment, so a browser can open, with this home and
    /// without anything that would sign in some other way.
    pub fn cli(&self, args: &[String]) -> std::process::Command {
        let mut cmd = std::process::Command::new(&self.bin);
        cmd.args(args).env("CLAUDE_CONFIG_DIR", &self.dir);
        for (name, _) in std::env::vars_os() {
            let name = name.to_string_lossy();
            if name.starts_with("ANTHROPIC_")
                || name.starts_with("CLAUDE_CODE_USE_")
                || name.starts_with("CLAUDE_CODE_OAUTH")
            {
                cmd.env_remove(&*name);
            }
        }
        cmd
    }
}

/// Who a home is signed in to Claude as, from `claude auth status --json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedIn {
    pub email: Option<String>,
    /// The subscription: `pro`, `max`.
    pub plan: Option<String>,
    /// When the sign-in ends, as Claude Code says it (an ISO time or epoch
    /// milliseconds).
    pub ends: Option<String>,
}

impl SignedIn {
    /// A claude.ai sign-in from `auth status --json`; `None` for anything
    /// else (signed out, an API key, a Console or cloud provider sign-in).
    pub fn from_status(status: &Value) -> Option<Self> {
        if status["loggedIn"] != true || status["authMethod"] != "claude.ai" {
            return None;
        }
        if status.get("apiKeySource").is_some_and(|s| !s.is_null()) {
            return None;
        }
        let text = |v: &Value| match v {
            Value::String(s) if !s.is_empty() => Some(s.clone()),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        };
        Some(Self {
            email: text(&status["email"]),
            plan: text(&status["subscriptionType"]),
            ends: text(&status["loginExpiresAt"]),
        })
    }

    /// When the sign-in ends, at the latest: Claude Code's
    /// `loginExpiresAt`, its refresh token's end. Claude Code 2.1.337 says
    /// it may end up to [`ENDS_EARLY_DAYS`] before (kb f218).
    pub fn ends_at(&self) -> Option<DateTime<Utc>> {
        let ends = self.ends.as_deref()?;
        DateTime::parse_from_rfc3339(ends)
            .map(|t| t.with_timezone(&Utc))
            .ok()
            .or_else(|| DateTime::from_timestamp_millis(ends.parse().ok()?))
    }
}

/// How long before `loginExpiresAt` a Claude sign-in may end (kb f218).
pub const ENDS_EARLY_DAYS: i64 = 3;

/// How long before `loginExpiresAt` Claude Code warns that a sign-in ends,
/// and `viy profile add` and `login` sign in again (kb f219).
pub const RENEW_DAYS: i64 = 10;

/// The folder the route runs Claude Code in: `terminal-chat` in the
/// user's runtime folder (`$XDG_RUNTIME_DIR`, which the sandbox covers),
/// else in the temp folder with the user's id. Its `work` folder is
/// Claude Code's working folder, which Claude Code names to the model
/// (kb f214), so neither its path nor its contents say anything of the
/// user's: it stays empty. Each process gets a folder of its own beside
/// it for its socket, MCP config and seeded history, removed with it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Run {
    pub dir: PathBuf,
}

impl Run {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    /// The user's: see the type's docs.
    pub fn for_user() -> io::Result<Self> {
        let runtime = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .filter(|d| d.is_absolute() && d.is_dir());
        let dir = match runtime {
            Some(d) => d.join("terminal-chat"),
            None => std::env::temp_dir().join(format!("terminal-chat-{}", own_uid()?)),
        };
        Ok(Self::new(dir))
    }

    pub fn work_dir(&self) -> PathBuf {
        self.dir.join("work")
    }

    /// The folders, the user's alone, and the working folder empty.
    pub fn prepare(&self) -> io::Result<()> {
        private_dir(&self.dir)?;
        let meta = std::fs::symlink_metadata(&self.dir)?;
        if !meta.is_dir() || meta.uid() != own_uid()? || meta.mode() & 0o077 != 0 {
            return Err(io::Error::other(format!(
                "{} is not a private folder of this user's",
                self.dir.display()
            )));
        }
        let work = self.work_dir();
        private_dir(&work)?;
        if std::fs::read_dir(&work)?.next().is_some() {
            std::fs::remove_dir_all(&work)?;
            private_dir(&work)?;
        }
        Ok(())
    }

    /// A new folder for one process.
    pub fn process_dir(&self, n: u64) -> io::Result<PathBuf> {
        let dir = self.dir.join(format!("p{}-{n}", std::process::id()));
        if dir.exists() {
            std::fs::remove_dir_all(&dir)?;
        }
        private_dir(&dir)?;
        Ok(dir)
    }
}

/// This process's user id, without `unsafe`: `/proc/self` is owned by it.
fn own_uid() -> io::Result<u32> {
    Ok(std::fs::metadata("/proc/self")?.uid())
}

fn private_dir(dir: &Path) -> io::Result<()> {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
}

#[cfg(test)]
#[path = "home_tests.rs"]
mod tests;
