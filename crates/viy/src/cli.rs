//! The command line: rpctl's `build_parser`, as Codex's clap derive
//! (codex-rs/cli/src/main.rs). Subcommands, flags, defaults, choices, exit
//! statuses and rpctl's help strings are kept; argparse's help layout is
//! not (flags.md F31). Long options may be abbreviated to any unique prefix,
//! as argparse allows. Checked against `tests/fixtures/cli/flags.json`.

use std::ffi::OsString;

use clap::Args;
use clap::CommandFactory;
use clap::FromArgMatches;
use clap::Parser;
use clap::Subcommand;
use clap::ValueEnum;

use crate::model::ModelArgs;
pub use crate::profile::ProfileArgs;
pub use crate::secret::SecretArgs;

pub const COMPLETION_ENV: &str = "VIY_SHELL_COMPLETE";

fn completion_shells() -> clap::builder::PossibleValuesParser {
    clap::builder::PossibleValuesParser::new(clap_complete::env::Shells::builtins().names())
}

#[derive(Debug, Parser)]
#[command(
    name = "viy",
    version,
    disable_help_subcommand = true,
    about = "viy - run Qwen3.8-27B-abliterated on a RunPod GPU pod and chat with it."
)]
struct Parsed {
    #[command(subcommand)]
    command: Option<Command>,
}

/// What `viy` was asked to do. `viy` alone opens the chat, as `codex`
/// does; rp asks for `rp chat` (kb d067).
#[derive(Debug)]
pub struct Cli {
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    #[command(about = "mark the current folder as a project (.viy/)")]
    Init(InitArgs),
    #[command(about = "copy rp's config and model profiles to viy's (rp's stay in place)")]
    Migrate(MigrateArgs),
    #[command(about = "create/resume the pod and wait for vLLM")]
    Up {
        #[arg(long, default_value_t = 2700, help = "seconds to wait for readiness")]
        timeout: u64,
        #[arg(
            long,
            help = "create the pod on the backup volume in its region, skipping DATA_CENTER_ID"
        )]
        backup: bool,
    },
    #[command(about = "pod state, GPU, hourly cost, vLLM readiness")]
    Status,
    #[command(about = "stage timings of recent boots against the budget")]
    Boots(BootsArgs),
    #[command(about = "read platform and container logs (no SSH required)")]
    Logs {
        #[arg(short, long)]
        follow: bool,
    },
    #[command(about = "stop the pod (resumable; ends GPU billing)")]
    Stop,
    #[command(about = "terminate the pod (weights stay on the volume)")]
    Down,
    #[command(
        about = "viy stop if nothing streamed for IDLE_TTL_MIN + REAP_GRACE_MIN (backup for the pod's own idle watchdog)"
    )]
    Reap {
        #[arg(long, help = "run viy reap every 5 minutes with a systemd user timer")]
        install: bool,
        #[arg(long, help = "print nothing (for the timer)")]
        quiet: bool,
    },
    #[command(
        about = "after a timeout: close open chats, viy stop, power off this PC",
        after_help = "viy shutdown 90m          in 90 minutes (also 1h30m, 45s, 2h; a bare number is minutes)\n\
                      viy shutdown 23:30        at the next 23:30\n\
                      viy shutdown --status     what is scheduled\n\
                      viy shutdown --cancel     cancel it\n\
                      Open chats are saved and closed, then viy stop runs; the PC powers off\n\
                      only once no pod of ours is left running. Anything that can't\n\
                      happen is flagged now and, with a desktop notification, when it fires."
    )]
    Shutdown(ShutdownArgs),
    #[command(about = "SSH forward to vLLM (the encrypted path; keeps RunPod's proxy out)")]
    Tunnel(TunnelArgs),
    #[command(about = "interactive streaming chat")]
    Chat(ChatArgs),
    // The saved chats, as Codex's session commands (kb d083).
    #[command(
        about = "resume a saved chat (picker by default; use --last to continue the most recent)"
    )]
    Resume(ResumeArgs),
    #[command(about = "fork a saved chat (picker by default; use --last to fork the most recent)")]
    Fork(ForkArgs),
    #[command(about = "archive a saved chat by id or name")]
    Archive(SessionArg),
    #[command(about = "unarchive a saved chat by id or name")]
    Unarchive(SessionArg),
    #[command(about = "permanently delete a saved chat by id or name")]
    Delete(DeleteArgs),
    #[command(
        about = "run viy non-interactively: one prompt, its answer on stdout",
        visible_alias = "e",
        args_conflicts_with_subcommands = true
    )]
    Exec(ExecArgs),
    #[command(
        about = "per-turn metrics, alarms and traces of viy chat",
        after_help = "viy trace                 recent turns: rounds, tool calls, time, alarms\n\
                      viy trace alarms          recent alarms (loops, errors, no answer, ...)\n\
                      viy trace stats           totals over recent turns\n\
                      viy trace SESSION_ID      one chat's timeline: rounds, tool calls, helpers"
    )]
    Trace(TraceArgs),
    #[command(about = "command-line tools the model keeps between chats")]
    Toolbox(ToolboxArgs),
    #[command(
        about = "the skills you saved for the model: ~/.config/viy/skills/ and this project's .viy/skills/"
    )]
    Skills,
    #[command(about = "manage model profiles (for a model swap)")]
    Model(ModelArgs),
    #[command(
        about = "primary and backup region, the backup's idle countdown, and RunPod's stock of our GPU types per region"
    )]
    Backup {
        #[arg(
            long,
            default_value_t = 1,
            help = "stock queries 5s apart (stock flickers; default 1)"
        )]
        samples: u32,
    },
    #[command(about = "manage the weights network volume")]
    Volume(VolumeArgs),
    #[command(
        about = "sign the default ChatGPT profile in again (viy profile add chatgpt <email> adds one)"
    )]
    Login(LoginArgs),
    #[command(about = "sign out of ChatGPT (/backend chatgpt)")]
    Logout,
    #[command(
        about = "the subscription accounts a chat picks with /backend and /profile, each a backend and an email: list, add|login|remove|default <backend> <email>"
    )]
    Profile(ProfileArgs),
    #[command(
        about = "the API keys and passwords viy reads, kept in viy's secrets: list, set|remove <NAME>, import"
    )]
    Secret(SecretArgs),
    /// Show or switch the machine-wide GPU rental provider.
    Provider {
        #[command(subcommand)]
        action: Option<ProviderAction>,
    },
    /// Print the shell script that enables viy tab completion.
    Completion {
        #[arg(default_value = "bash", value_parser = completion_shells())]
        shell: String,
    },
    /// Internal: collect a boot's logs next to its record; `viy up` starts
    /// it in the background (`viy_pod::wait::spawn_capture`).
    #[command(hide = true, name = "capture-boot")]
    CaptureBoot { boot_id: String, pod_id: String },
    /// Internal: developer tools, such as `viy dev drive`.
    #[command(hide = true)]
    Dev(DevArgs),
    /// Internal: the MCP relay Claude Code starts on the Claude route
    /// (kb d206): its stdio joined to the chat's socket.
    #[command(hide = true)]
    Relay { socket: std::path::PathBuf },
}

impl Command {
    /// The subcommand's name, as typed.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Init(_) => "init",
            Self::Migrate(_) => "migrate",
            Self::Up { .. } => "up",
            Self::Status => "status",
            Self::Boots(_) => "boots",
            Self::Logs { .. } => "logs",
            Self::Stop => "stop",
            Self::Down => "down",
            Self::Reap { .. } => "reap",
            Self::Shutdown(_) => "shutdown",
            Self::Tunnel(_) => "tunnel",
            Self::Chat(_) => "chat",
            Self::Resume(_) => "resume",
            Self::Fork(_) => "fork",
            Self::Archive(_) => "archive",
            Self::Unarchive(_) => "unarchive",
            Self::Delete(_) => "delete",
            Self::Exec(_) => "exec",
            Self::Trace(_) => "trace",
            Self::Toolbox(_) => "toolbox",
            Self::Skills => "skills",
            Self::Model(_) => "model",
            Self::Backup { .. } => "backup",
            Self::Volume(_) => "volume",
            Self::Login(_) => "login",
            Self::Logout => "logout",
            Self::Profile(_) => "profile",
            Self::Secret(_) => "secret",
            Self::Provider { .. } => "provider",
            Self::Completion { .. } => "completion",
            Self::CaptureBoot { .. } => "capture-boot",
            Self::Dev(_) => "dev",
            Self::Relay { .. } => "relay",
        }
    }
}

#[derive(Debug, Subcommand)]
pub enum ProviderAction {
    /// Show the selected provider and locally recorded resources.
    Show {
        #[arg(value_parser = viy_config::Rental::NAMES)]
        provider: Option<String>,
    },
    /// List supported providers and mark the selected one.
    List,
    /// Select Nebius, optionally in a specific region.
    Nebius {
        #[arg(long)]
        region: Option<String>,
    },
    /// Select RunPod.
    Runpod,
    /// Select RunPod or Nebius. Choosing a provider does not allocate a GPU.
    Use {
        #[arg(value_parser = viy_config::Rental::NAMES)]
        provider: String,
        #[arg(long)]
        region: Option<String>,
    },
    /// Show live regional RTX PRO 6000 capacity.
    Stock {
        #[arg(value_parser = ["nebius"])]
        provider: String,
    },
}

#[derive(Debug, Args)]
pub struct DevArgs {
    #[command(subcommand)]
    pub command: DevCommand,
}

#[derive(Debug, Subcommand)]
pub enum DevCommand {
    /// Runs a scenario through the chat against a model server and prints
    /// its events as JSON lines (implementation plan 3.4).
    Drive {
        scenario: std::path::PathBuf,
        /// The model server's base URL.
        #[arg(long)]
        url: String,
        /// Where to write the chat's date and the questions asked, as JSON.
        #[arg(long)]
        result: Option<std::path::PathBuf>,
        /// Where the chat runs, in place of the working directory: the
        /// project and the workspace are found from there.
        #[arg(long)]
        dir: Option<std::path::PathBuf>,
        /// Against a real server: viy's own config under the scenario's,
        /// not DEFAULTS and the fake key; the scripted responses are unused.
        #[arg(long)]
        live: bool,
        /// Where to append every main-chat request's reply, one JSON line
        /// each, as rpctl's bench harnesses logged them (bench/capcheck,
        /// bench/workflows): turn, round, secs, tools, finish, usage, text,
        /// reasoning, tool calls.
        #[arg(long)]
        rounds: Option<std::path::PathBuf>,
        /// abliteration.ai's API, without `/v1`, in place of the real one:
        /// a fake that stands in for it (bench/abliteration's dry runs).
        #[arg(long, value_name = "URL")]
        abliteration_base: Option<String>,
    },
    /// Opens the chat in viy's terminal UI against a model server, with
    /// viy's own config and build tools off (they come with phase 4); the
    /// plain renderer, one message per line of stdin, when stdin or stdout
    /// is not a terminal or with --plain.
    Chat {
        /// The model server's base URL.
        #[arg(long)]
        url: String,
        /// Where the chat runs, in place of the working directory.
        #[arg(long)]
        dir: Option<std::path::PathBuf>,
        /// Line output, as for a pipe.
        #[arg(long)]
        plain: bool,
    },
    /// Runs a command with the model server in its environment:
    /// VLLM_BASE_URL, VLLM_API_KEY and SERVED_MODEL_NAME from viy's config
    /// and the pod, as `viy chat` finds them, for live benches. The pod's
    /// activity is touched while it runs; its exit status is viy's.
    WithModel {
        /// The command and its arguments.
        #[arg(required = true, trailing_var_arg = true, allow_hyphen_values = true)]
        command: Vec<std::ffi::OsString>,
    },
    /// For the benches that replay a chat's last round (bench/capcheck,
    /// bench/reasoning-ab): JSON lines on stdin, one answer line each on
    /// stdout. `{"op": "system"}` gives the system prompt viy's chat sends
    /// from this workspace and config, `{"op": "body", "messages", "tools"}`
    /// the request body it sends for those messages (tools `auto`, `none`
    /// or `omit`), `{"op": "notice", "messages"}` the messages with the
    /// tool-budget notice. No request is made.
    Payload {
        /// Where the chat runs, in place of the working directory.
        #[arg(long)]
        dir: Option<std::path::PathBuf>,
        /// A config value over viy's own, as KEY=VALUE; repeatable.
        #[arg(long = "set", value_name = "KEY=VALUE")]
        set: Vec<String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum BootsAction {
    List,
    Show,
}

/// `viy migrate`'s flags, viy's own: the cutover from rp (kb d135).
#[derive(Debug, Args)]
pub struct MigrateArgs {
    #[arg(
        long,
        help = "the cutover: copy rp's chats, toolbox, input history and the model's encrypted repositories, move the pod state to viy's, and swap the reap timers"
    )]
    pub finish: bool,
    #[arg(
        long,
        requires = "finish",
        help = "say what --finish would do, and change nothing"
    )]
    pub dry_run: bool,
}

/// `viy init`'s flags: rp's `init` has none; `--kb` and the three that
/// need it write the knowledge base (kb d112).
#[derive(Debug, Args)]
pub struct InitArgs {
    #[arg(
        long,
        help = "also set up a self-checking knowledge base here: the agent's guide, kb/, its checkers and their git hook"
    )]
    pub kb: bool,
    #[arg(
        long,
        requires = "kb",
        value_name = "NAME",
        help = "the project's name in README.md and the guide (default: the folder's)"
    )]
    pub project: Option<String>,
    #[arg(
        long,
        requires = "kb",
        value_name = "TEXT",
        help = "one line on what the project is betting on"
    )]
    pub context: Option<String>,
    #[arg(long, requires = "kb", value_name = "YYYY-MM-DD", value_parser = viy_agent::kb::parse_day0, help = "pin a validation calendar from this date")]
    pub day0: Option<chrono::NaiveDate>,
}

#[derive(Debug, Args)]
pub struct BootsArgs {
    #[arg(value_enum, default_value_t = BootsAction::List)]
    pub action: BootsAction,
    #[arg(help = "boot id (or part of it) for show; default latest")]
    pub boot: Option<String>,
    #[arg(short = 'n', default_value_t = 10, help = "how many to list")]
    pub n: usize,
}

#[derive(Debug, Args)]
pub struct ShutdownArgs {
    #[arg(help = "duration (90m, 1h30m) or clock time (23:30)")]
    pub when: Option<String>,
    #[arg(long, help = "close chats and viy stop, but leave this PC on")]
    pub no_poweroff: bool,
    #[arg(
        short,
        long,
        help = "count down in this terminal instead of the background"
    )]
    pub foreground: bool,
    #[arg(long, help = "show the scheduled shutdown")]
    pub status: bool,
    #[arg(long, help = "cancel the scheduled shutdown")]
    pub cancel: bool,
    // Set by the scheduled run itself.
    #[arg(long, hide = true)]
    pub run_at: Option<String>,
}

impl ShutdownArgs {
    /// Whether the shutdown powers this PC off (not `--no-poweroff`).
    pub fn poweroff(&self) -> bool {
        !self.no_poweroff
    }
}

#[derive(Debug, Clone, Args)]
pub struct TunnelArgs {
    #[arg(short, long, help = "detach instead of holding the terminal")]
    pub background: bool,
    #[arg(long, help = "stop a backgrounded tunnel")]
    pub stop: bool,
    #[arg(long, help = "show tunnel state and the pinned host key")]
    pub status: bool,
    #[arg(
        long,
        help = "drop the pinned SSH host key (only for a known-good change)"
    )]
    pub forget_key: bool,
}

#[derive(Debug, Default, Args)]
pub struct ChatArgs {
    #[arg(long, help = "override the endpoint base URL")]
    pub url: Option<String>,
    #[arg(long, help = "initial system prompt")]
    pub system: Option<String>,
    #[arg(
        long,
        help = "a chat for another program: JSON lines in on stdin, out on stdout"
    )]
    pub json: bool,
    #[arg(
        long,
        requires = "json",
        help = "with --json: the caller answers safeguard questions (otherwise no)"
    )]
    pub answer_questions: bool,
}

/// Which saved chat a session command takes, as Codex's.
#[derive(Debug, Default, Args)]
pub struct Pick {
    /// The chat's id, or its exact name; without one, a picker.
    #[arg(value_name = "SESSION_ID")]
    pub session_id: Option<String>,
    #[arg(long, help = "the most recent chat, without the picker")]
    pub last: bool,
    #[arg(long, help = "chats of every project, not only this one")]
    pub all: bool,
}

#[derive(Debug, Default, Args)]
pub struct ResumeArgs {
    #[command(flatten)]
    pub pick: Pick,
    #[arg(
        long,
        help = "include one-shot chats (viy exec) in the picker and --last"
    )]
    pub include_non_interactive: bool,
    #[arg(long, help = "override the endpoint base URL")]
    pub url: Option<String>,
}

#[derive(Debug, Default, Args)]
pub struct ForkArgs {
    #[command(flatten)]
    pub pick: Pick,
    #[arg(long, help = "override the endpoint base URL")]
    pub url: Option<String>,
}

/// `viy login` (kb d204).
#[derive(Debug, Args)]
pub struct LoginArgs {
    #[arg(
        long,
        help = "sign in with a code shown here, in a browser anywhere (no browser on this machine)"
    )]
    pub device_auth: bool,
    #[arg(
        long,
        help = "say whether you are signed in",
        conflicts_with = "device_auth"
    )]
    pub status: bool,
}

#[derive(Debug, Args)]
pub struct SessionArg {
    /// The chat's id, or its exact name.
    #[arg(value_name = "SESSION")]
    pub session: String,
}

#[derive(Debug, Args)]
pub struct DeleteArgs {
    #[command(flatten)]
    pub target: SessionArg,
    #[arg(long, help = "delete without asking; SESSION must be an id")]
    pub force: bool,
}

#[derive(Debug, Args)]
pub struct ExecArgs {
    #[command(subcommand)]
    pub command: Option<ExecCommand>,
    /// The prompt; read from stdin when omitted or `-`.
    pub prompt: Option<String>,
    #[arg(long, global = true, help = "override the endpoint base URL")]
    pub url: Option<String>,
    #[arg(long, global = true, help = "the system prompt")]
    pub system: Option<String>,
    #[arg(long, global = true, help = "also print the reasoning trace")]
    pub think: bool,
    #[arg(long, global = true, help = "run without saving the chat")]
    pub ephemeral: bool,
    #[arg(
        long,
        global = true,
        help = "print the run as JSON lines on stdout (Codex's exec events)"
    )]
    pub json: bool,
}

#[derive(Debug, Subcommand)]
pub enum ExecCommand {
    /// Resume a saved chat by id or name, or the most recent with --last,
    /// and send the prompt.
    Resume(ExecResumeArgs),
    /// Fork a saved chat by id or name into a new one, and send the
    /// prompt.
    Fork(ExecForkArgs),
}

#[derive(Debug, Args)]
pub struct ExecResumeArgs {
    /// The chat's id or exact name; with --last, the prompt.
    #[arg(value_name = "SESSION_ID")]
    pub session_id: Option<String>,
    /// The prompt; read from stdin when omitted or `-`.
    pub prompt: Option<String>,
    #[arg(long, help = "the most recent chat, one-shot ones included")]
    pub last: bool,
    #[arg(long, help = "chats of every project, not only this one")]
    pub all: bool,
}

impl ExecResumeArgs {
    /// (session, prompt): with --last, a lone positional is the prompt, as
    /// Codex's `exec resume --last PROMPT`.
    pub fn split(&self) -> (Option<&str>, Option<&str>) {
        if self.last && self.prompt.is_none() {
            (None, self.session_id.as_deref())
        } else {
            (self.session_id.as_deref(), self.prompt.as_deref())
        }
    }
}

#[derive(Debug, Args)]
pub struct ExecForkArgs {
    /// The chat's id or exact name.
    #[arg(value_name = "SESSION_ID")]
    pub session_id: String,
    /// The prompt; read from stdin when omitted or `-`.
    pub prompt: Option<String>,
}

#[derive(Debug, Args)]
pub struct TraceArgs {
    #[arg(default_value = "")]
    pub what: String,
    #[arg(
        short = 'n',
        help = "how many rows (default 30; a session's whole timeline)"
    )]
    pub n: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ToolboxAction {
    List,
    Show,
    Find,
    Check,
    Path,
    Add,
    Rm,
}

#[derive(Debug, Args)]
pub struct ToolboxArgs {
    #[arg(value_enum, default_value_t = ToolboxAction::List)]
    pub action: ToolboxAction,
    #[arg(help = "show/rm: a tool name; find: words; add: a directory")]
    pub arg: Vec<String>,
    #[arg(long, help = "add/rm: the global toolbox instead of this project's")]
    pub global: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum VolumeAction {
    List,
    Create,
    Delete,
}

#[derive(Debug, Args)]
pub struct VolumeArgs {
    #[arg(value_enum)]
    pub action: VolumeAction,
    #[arg(long)]
    pub volume_id: Option<String>,
}

/// The parser, with argparse's abbreviated long options in every
/// subcommand (clap's setting does not propagate).
pub fn command() -> clap::Command {
    Parsed::command().mut_subcommands(|sub| sub.infer_long_args(true))
}

/// Parses `args` (without the program name). An `Err` is a usage error,
/// `--help` or `--version`, to be printed and exited with.
pub fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Cli, clap::Error> {
    let argv = std::iter::once(OsString::from("viy")).chain(args);
    let matches = command().try_get_matches_from(argv)?;
    let parsed = Parsed::from_arg_matches(&matches)?;
    Ok(Cli {
        command: parsed
            .command
            .unwrap_or_else(|| Command::Chat(ChatArgs::default())),
    })
}

#[cfg(test)]
#[path = "cli_tests.rs"]
mod tests;
