//! The chat's own Codex home (`CODEX_HOME`): its sign-in (`auth.json`, kept
//! in a file by Codex), its `config.toml` ([`CONFIG`]), the model catalog
//! it is started with, and an empty working folder. Apart from the user's
//! `~/.codex`, so nothing there (their instructions, skills, MCP servers,
//! plugins) reaches the chat, and nothing of the chat reaches their Codex.

use std::io;
use std::os::unix::fs::DirBuilderExt as _;
use std::path::Path;
use std::path::PathBuf;
use std::process::Stdio;

/// Codex as the chat uses it: no tool, instruction, memory, plugin or
/// telemetry of its own, so a thread's model sees what the chat sends and
/// calls only the chat's tools (kb d204). Written to `config.toml` before
/// each start, when it differs.
pub const CONFIG: &str = r#"# Written by the chat for its ChatGPT route; rewritten when it differs.
approval_policy = "never"
sandbox_mode = "read-only"
web_search = "disabled"
project_doc_max_bytes = 0
include_permissions_instructions = false
include_apps_instructions = false
include_collaboration_mode_instructions = false
include_environment_context = false
check_for_update_on_startup = false
cli_auth_credentials_store = "file"
forced_login_method = "chatgpt"

[history]
persistence = "none"

[analytics]
enabled = false

[feedback]
enabled = false

[tools.update_plan]
enabled = false

[tools.experimental_request_user_input]
enabled = false

[agents]
enabled = false

[memories]
generate_memories = false
use_memories = false

[skills]
include_instructions = false

[skills.bundled]
enabled = false

[features]
apps = false
browser_use = false
browser_use_external = false
code_mode_host = false
computer_use = false
daemon_auto_start = false
daemon_updates = false
goals = false
hooks = false
image_generation = false
in_app_browser = false
plugins = false
remote_plugin = false
shell_snapshot = false
shell_tool = false
skill_mcp_dependency_install = false
sleep_tool = false
suppress_model_change_announcements = true
tool_suggest = false
unified_exec = false
view_image = false
"#;

/// The client name Codex's requests carry (its `originator`): neutral,
/// naming neither the user nor the chat (CLAUDE.md: no "viy" in a header).
pub const CLIENT_NAME: &str = "terminal_chat";

/// What the app-server is given of the user's environment besides `PATH`:
/// how to reach the network and trust its certificates.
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
];

/// Where the chat's Codex lives, and which `codex` runs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Home {
    pub dir: PathBuf,
    /// CODEX_BIN: a path, or a name looked up on `PATH`.
    pub bin: PathBuf,
}

impl Home {
    pub fn new(dir: impl Into<PathBuf>, bin: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            bin: bin.into(),
        }
    }

    /// The chat's Codex home in viy's state folder, run by `codex_bin`
    /// (CODEX_BIN; `codex` when it is empty).
    pub fn in_state(state_dir: &Path, codex_bin: Option<&str>) -> Self {
        let bin = codex_bin
            .map(str::trim)
            .filter(|b| !b.is_empty())
            .unwrap_or("codex");
        Self::new(state_dir.join("codex"), bin)
    }

    pub fn config_file(&self) -> PathBuf {
        self.dir.join("config.toml")
    }

    /// The catalog the app-server is started with ([`crate::catalog`]).
    pub fn catalog_file(&self) -> PathBuf {
        self.dir.join("catalog.json")
    }

    /// Codex's own copy of the model list, written when it fetches one.
    pub fn models_cache(&self) -> PathBuf {
        self.dir.join("models_cache.json")
    }

    /// The app-server's working folder: empty, so no project file of the
    /// user's is read as instructions.
    pub fn work_dir(&self) -> PathBuf {
        self.dir.join("work")
    }

    /// The folders, private to the user, and `config.toml` as [`CONFIG`].
    pub fn prepare(&self) -> io::Result<()> {
        let mut dirs = std::fs::DirBuilder::new();
        dirs.recursive(true).mode(0o700);
        dirs.create(&self.dir)?;
        dirs.create(self.work_dir())?;
        let path = self.config_file();
        if std::fs::read_to_string(&path).ok().as_deref() != Some(CONFIG) {
            let tmp = self.dir.join("config.toml.tmp");
            std::fs::write(&tmp, CONFIG)?;
            std::fs::rename(&tmp, &path)?;
        }
        Ok(())
    }

    /// `codex app-server` on stdio, started with `catalog` when given. Its
    /// environment is cleared down to `PATH`, the network settings and this
    /// home; it dies with the chat.
    pub fn app_server(&self, catalog: Option<&Path>) -> tokio::process::Command {
        let mut cmd = tokio::process::Command::new(&self.bin);
        cmd.arg("app-server");
        if let Some(catalog) = catalog {
            cmd.arg("-c")
                .arg(format!("model_catalog_json={}", toml_string(catalog)));
        }
        cmd.env_clear();
        if let Some(path) = std::env::var_os("PATH") {
            cmd.env("PATH", path);
        }
        for name in PASSED_ENV {
            if let Some(value) = std::env::var_os(name) {
                cmd.env(name, value);
            }
        }
        cmd.env("HOME", &self.dir)
            .env("CODEX_HOME", &self.dir)
            .env("LANG", "C.UTF-8")
            .env("RUST_LOG", "error")
            .env("NO_COLOR", "1")
            .current_dir(self.work_dir())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        cmd
    }

    /// `codex <args>` for the user at the terminal (`viy login`, `viy
    /// logout`): their environment, so a browser can open, with this home.
    pub fn cli(&self, args: &[String]) -> std::process::Command {
        let mut cmd = std::process::Command::new(&self.bin);
        cmd.args(args)
            .env("CODEX_HOME", &self.dir)
            .current_dir(self.work_dir());
        cmd
    }
}

/// `path` as a TOML string.
fn toml_string(path: &Path) -> String {
    serde_json::Value::String(path.display().to_string()).to_string()
}

#[cfg(test)]
#[path = "home_tests.rs"]
mod tests;
