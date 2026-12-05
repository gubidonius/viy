//! Running the model's tool calls (rpctl chat.py `_run_tool_calls`,
//! `_parallel_ok`, `_call_one`, `_defuse`, `_dispatch_tool`,
//! `_tool_run_shell`, `_approve_auto`'s hearing, `_report_quarantine`).
//!
//! Every call gets a result, in order: a tool that is off, or that viy
//! does not have yet (ask_claude and find_tool until phase 7),
//! answers rpctl's "is off" error, which rpctl gives when the tool is off.
//! web_search and fetch_url run in [`super::web`]. Every result passes
//! [`untrusted::neutralize`] before the model sees it.
//!
//! run_shell runs each command in the sandbox (`viy_tools::sandbox`) after
//! the approval decision (`approve::decide`), moves out what a command
//! made that runs code outside the sandbox, and reports the output. A
//! network command's only way out is the egress proxy
//! (`viy_tools::egress`): its policy is shown before the question and told
//! to the reviewer, and what it reached and blocked comes back in the
//! result. The model's own repository (sandboxgit.py) is not
//! offered, as rpctl in a workspace where it does not apply; the toolbox
//! and /ssh servers come with phases 7 and later.

use std::ffi::OsString;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::LazyLock;
use std::time::Duration;
use std::time::Instant;
use std::time::SystemTime;

use regex::Regex;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;
use viy_protocol::Answer;
use viy_protocol::EventMsg;
use viy_protocol::NoticeEvent;
use viy_protocol::NoticeLevel;
use viy_protocol::Question;
use viy_protocol::QuestionKind;
use viy_protocol::ToolCallBeginEvent;
use viy_protocol::ToolCallEndEvent;
use viy_protocol::ToolCallOutputDeltaEvent;
use viy_protocol::ToolCallStatus;
use viy_tools::approve;
use viy_tools::approve::Decision;
use viy_tools::approve::Facts;
use viy_tools::approve::Hearing;
use viy_tools::approve::Pending;
use viy_tools::approve::Review;
use viy_tools::approve::Verdict;
use viy_tools::build;
use viy_tools::doctrines;
use viy_tools::egress;
use viy_tools::egress::Policy;
use viy_tools::egress::Proxy;
use viy_tools::quarantine;
use viy_tools::sandbox;
use viy_tools::sandbox::Jail;
use viy_tools::sandbox::Net;
use viy_tools::untrusted;

use super::Chat;
use super::notice;
use crate::engine::TurnContext;
use crate::files;
use crate::stream::ToolCall;

/// A command that runs git, for run_shell's `git_note` (rp's `\bgit\b`).
static GIT_WORD: LazyLock<Regex> = LazyLock::new(|| rx(r"\bgit\b"));

/// A shell command's errors that the sandbox causes (kb d195): a write
/// outside the workspace, a refused socket or syscall.
static SANDBOX_ERROR: LazyLock<Regex> = LazyLock::new(|| {
    rx(
        r"Read-only file system|Address family not supported|Operation not permitted|Permission denied",
    )
});

/// What the hint for a command the sandbox stopped says (kb d195, Codex's
/// on_request.md: escalate rather than ask the user to run it).
pub(crate) const ESCALATE_HINT: &str = "this ran in the sandbox. If the sandbox is what stopped it (a \
     read-only file system outside the workspace, a hidden folder, a refused socket), call \
     run_shell again with sandbox_permissions=\"require_escalated\" and a one-line \
     justification: the user is asked, and it runs outside the sandbox. If not, fix the \
     command. Do not ask the user to run it.";

/// A shell command's errors that say it had no network.
static NET_ERROR: LazyLock<Regex> = LazyLock::new(|| {
    rx(
        r"(?i)Temporary failure in name resolution|Could not resolve host|Network is unreachable|Name or service not known|getaddrinfo|ENOTFOUND|EAI_AGAIN|NewConnectionError|Failed to establish a new connection",
    )
});

/// A tool that connected directly instead of through the egress proxy
/// (rpctl's `_DIRECT_NET_ERROR`).
static DIRECT_NET_ERROR: LazyLock<Regex> = LazyLock::new(|| {
    rx(&format!(
        "{}|Couldn't connect to server|Connection refused|ECONNREFUSED|ENETUNREACH|connect: \
         Network|No route to host|Failed to connect",
        NET_ERROR.as_str()
    ))
});

/// Commands that usually need the network (some, like `curl -s`, fail
/// silently).
static NET_CMD: LazyLock<Regex> = LazyLock::new(|| {
    rx(
        r"\b(curl|wget|git\s+(clone|fetch|pull|push)|pip3?\s+(install|download)|npm\s+(install|i|ci)|yarn|pnpm|cargo\s+(install|fetch|build)|go\s+(get|mod)|apt|docker\s+pull|uv\s+(pip|sync|add))\b",
    )
});

/// The start of rpctl's `_PAGE_FETCH`: a program that reads web pages.
static PAGE_FETCHER: LazyLock<Regex> =
    LazyLock::new(|| rx(r"\b(curl|wget|lynx|w3m|urlopen|urllib\.request|requests\.get|httpx)\b"));
static URL_START: LazyLock<Regex> = LazyLock::new(|| rx(r"https?://"));

fn rx(pattern: &str) -> Regex {
    match Regex::new(pattern) {
        Ok(r) => r,
        Err(e) => panic!("tools.rs pattern {pattern:?}: {e}"),
    }
}

/// rpctl's `_PAGE_FETCH`: a page-reading program, then within 2000
/// characters an http(s) URL that is not the machine's own (the lookahead
/// written as code).
fn reads_a_page(cmd: &str) -> bool {
    PAGE_FETCHER.find_iter(cmd).any(|m| {
        let rest = &cmd[m.end()..];
        let window = rest.char_indices().nth(2000).map_or(rest.len(), |(i, _)| i);
        URL_START.find_iter(rest).any(|u| {
            u.start() <= window && {
                let host = &rest[u.end()..];
                !["127.", "localhost", "0.0.0.0", "[::1]"]
                    .iter()
                    .any(|p| host.starts_with(p))
            }
        })
    })
}

/// A call's arguments as an object: empty is `{}`; anything else that is
/// not a JSON object is the error the model gets.
pub(super) fn parse_args(raw: &str) -> Result<Map<String, Value>, Value> {
    if raw.trim().is_empty() {
        return Ok(Map::new());
    }
    match serde_json::from_str::<Value>(raw) {
        Ok(Value::Object(m)) => Ok(m),
        Ok(_) => Err(json!({"error": "arguments must be a JSON object"})),
        Err(e) => Err(json!({"error": format!("could not parse arguments: {e}")})),
    }
}

/// Whether a call's arguments are a JSON object, which vLLM parses every
/// past call's arguments into before rendering the template (rp's
/// `_args_ok`).
pub(crate) fn args_ok(raw: &str) -> bool {
    matches!(serde_json::from_str::<Value>(raw), Ok(Value::Object(_)))
}

/// How long a chat's first sandboxed command waits for the walk of the
/// home (kb d195; 240-300 ms here, kb f203).
pub(crate) const HOST_VIEW_DEADLINE: std::time::Duration = std::time::Duration::from_secs(15);

/// What the escalation question says "this chat" does (kb d198).
pub const THIS_CHAT_SAID: &str = "  this chat (c): this same command runs unasked for the rest of \
     this chat; with untrusted text in it, only while nothing in the workspace changes between \
     its runs";
/// Said when a command runs by the user's yes for this chat.
pub const FOR_CHAT_SAID: &str = "  outside the sandbox: you said yes to this command for this chat";
/// Said when that yes no longer holds.
pub const FOR_CHAT_LAPSED: &str = "  you said yes to this command for this chat, but the workspace \
     changed since its last run, and untrusted text is in the chat";
/// Said when viy could not tell.
pub const FOR_CHAT_UNKNOWN: &str = "  you said yes to this command for this chat, but viy could \
     not tell whether the workspace changed since its last run (too big to look through in 2 s, \
     or a folder it cannot read), and untrusted text is in the chat";

/// How long the walk of the workspace for a change may take; past it, the
/// yes for this chat does not hold.
const FOR_CHAT_WALK: Duration = Duration::from_secs(2);

/// A command the user said yes to outside the sandbox for the rest of the
/// chat (kb d198; Codex's `ApprovedForSession`, kept by the command's
/// text). Its run's output is untrusted text, so the chat soon has some:
/// from then on it holds only while nothing in the workspace (and the
/// read-write mounts) changed since its last run, since a script reaches
/// helpers, configs and code it does not name, and an injected page could
/// have the model change any of them.
#[derive(Debug, Clone)]
pub(crate) struct ForChat {
    /// When its last run ended.
    since: SystemTime,
}

/// What a walk for changes found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Walked {
    Unchanged,
    Changed,
    /// Past [`FOR_CHAT_WALK`], or a folder it could not read.
    Unknown,
}

/// Whether anything under `roots` was made, changed or removed at or after
/// `since` (its ctime, which no command can set back). A ctime comes from
/// the kernel's coarse clock, up to a tick (1-10 ms) behind: the model's
/// next write is a whole request after the run, and nothing of the
/// sandbox's outlives its command (bwrap's own pid namespace). `.git`
/// folders (read-only in the sandbox from the command after the one that
/// made them, which changed their parent) and viy's own `.viy`/`.rpctl`
/// are not looked into; symbolic links are not followed.
fn changed_since(roots: &[PathBuf], since: SystemTime) -> Walked {
    use std::os::unix::fs::MetadataExt;
    let Ok(since) = since.duration_since(SystemTime::UNIX_EPOCH) else {
        return Walked::Unknown;
    };
    let after = |m: &std::fs::Metadata| {
        let ctime = Duration::new(
            u64::try_from(m.ctime()).unwrap_or(0),
            u32::try_from(m.ctime_nsec()).unwrap_or(0),
        );
        ctime >= since
    };
    let deadline = Instant::now() + FOR_CHAT_WALK;
    let mut dirs = roots.to_vec();
    while let Some(dir) = dirs.pop() {
        if Instant::now() > deadline {
            return Walked::Unknown;
        }
        match std::fs::symlink_metadata(&dir) {
            Ok(m) if after(&m) => return Walked::Changed,
            Ok(_) => {}
            Err(_) => return Walked::Unknown,
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return Walked::Unknown;
        };
        for e in entries {
            let Ok(m) = e.and_then(|e| e.metadata().map(|m| (e, m))) else {
                return Walked::Unknown;
            };
            let (e, m) = m;
            if m.is_dir() {
                let name = e.file_name();
                if name != ".git" && name != ".viy" && name != ".rpctl" {
                    dirs.push(e.path());
                }
            } else if after(&m) {
                return Walked::Changed;
            }
        }
    }
    Walked::Unchanged
}

/// run_shell's `sandbox_permissions` for a run outside the sandbox (Codex's
/// name, kb d195).
pub(crate) const ESCALATED: &str = "require_escalated";

/// The longest command asked about outside the sandbox: the question shows
/// all of it, so a longer one is refused rather than cut.
pub(crate) const ESCALATED_SHOWN: usize = 4000;

/// rp's `needs_network in (True, "true", "True", 1, "1")`.
fn wants_network(v: Option<&Value>) -> bool {
    match v {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => s == "true" || s == "True" || s == "1",
        Some(Value::Number(n)) => n.as_f64() == Some(1.0),
        _ => false,
    }
}

/// How a result ended, for the tool card.
fn status_of(result: &Value) -> ToolCallStatus {
    if result.get("declined").is_some() || result.get("denied").is_some() {
        ToolCallStatus::Declined
    } else if result.get("error").is_some() {
        ToolCallStatus::Failed
    } else {
        ToolCallStatus::Completed
    }
}

/// What the tool card's header shows for a call: the argument rp prints.
fn summary(name: &str, args: &Map<String, Value>) -> String {
    if name == "find_tool" {
        // rp's `[find_tool]` line: the name, else the query, else "all"
        return untrusted::terminal_safe(&crate::toolbox::find_what(args), Some(80));
    }
    if name == "load_skill" {
        let field = |k: &str| args.get(k).and_then(Value::as_str).unwrap_or_default();
        let shown = match field("file").trim() {
            "" => field("name").to_string(),
            file => format!("{} {file}", field("name")),
        };
        return untrusted::terminal_safe(&shown, Some(200));
    }
    let key = match name {
        "run_shell" => "command",
        "web_search" => "query",
        "fetch_url" => "url",
        "ask_claude" => "task",
        _ => "path",
    };
    let shown = match args.get(key) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    };
    untrusted::terminal_safe(&shown, Some(300))
}

/// The approval decision's way to the user, the reviewer and the rules
/// file, from inside a turn.
struct ChatHearing<'a> {
    ctx: &'a TurnContext,
    /// Where the user's doctrines are read from when the reviewer is asked
    /// (new in viy, kb d109).
    doctrines: Vec<doctrines::Source>,
    review: Review<'a>,
    http: &'a dyn viy_http::HttpClient,
    rules_path: &'a Path,
}

impl Hearing for ChatHearing<'_> {
    fn say(&mut self, n: NoticeEvent) {
        self.ctx.emit(EventMsg::Notice(n));
    }

    fn ask(&mut self, question: Question) -> Pending<'_, Answer> {
        self.ctx.ask(&question)
    }

    /// rpctl's review, and a second one with the user's doctrines when
    /// there are any; the stricter holds. They are read only now, when a
    /// command reaches the reviewer, off the engine's thread.
    fn review(&mut self) -> Pending<'_, Verdict> {
        let sources = self.doctrines.clone();
        Box::pin(reviewed(&self.review, sources, self.http))
    }

    fn rules(&mut self) -> Vec<Vec<String>> {
        approve::load_rules(self.rules_path)
    }

    fn save_rule(&mut self, prefix: &[String]) -> Result<(), String> {
        approve::add_rule(self.rules_path, prefix).map_err(|e| e.to_string())
    }
}

/// `review`, and a second time with the user's doctrines from `sources`
/// when there are any; the stricter holds. The doctrines are read off the
/// engine's thread, when a command reaches the reviewer.
pub(crate) async fn reviewed(
    review: &Review<'_>,
    sources: Vec<doctrines::Source>,
    http: &dyn viy_http::HttpClient,
) -> Verdict {
    let policy = tokio::task::spawn_blocking(move || {
        doctrines::policy(&doctrines::load(&sources).doctrines)
    })
    .await
    .unwrap_or_else(|e| Err(e.to_string()));
    approve::review_with_doctrines(review, policy, http).await
}

impl Chat {
    /// Whether "yes for this chat" may cover `cmd` (kb d198): it runs
    /// only scripts named by their path ([`approve::this_chat_ok`]), each
    /// in the workspace or a read-write mount (`roots`), which the walk for
    /// changes looks through.
    async fn this_chat_ok(&mut self, cmd: &str, roots: &[PathBuf]) -> bool {
        if !approve::this_chat_ok(cmd) {
            return false;
        }
        let roots: Vec<PathBuf> = roots
            .iter()
            .filter_map(|r| std::fs::canonicalize(r).ok())
            .collect();
        let inside = |f: &Path| {
            std::fs::canonicalize(f).is_ok_and(|f| roots.iter().any(|r| f.starts_with(r)))
        };
        // Each program word, from the folder the `cd`s before it lead to.
        let Some(p) = approve::plain_pipeline(cmd) else {
            return false;
        };
        let mut cwd = self.places.workspace.clone();
        for seg in &p.segments {
            if seg[0] == "cd" {
                cwd = cwd.join(&seg[1]);
            } else if !inside(&cwd.join(&seg[0])) {
                return false;
            }
        }
        // And whatever else viy finds it would run.
        let paths = self.command_paths().await;
        let files = crate::shell::run_files(cmd, &self.places.workspace, &self.places.home, &paths);
        files.iter().all(|f| inside(f))
    }

    /// Whether every delete in `cmd` is one git can undo or a build makes again
    /// (kb d197), the command starting in `ws`: git runs only in a repository
    /// whose `.git` was not made or changed while the model was at work, off
    /// the async thread. Without the log of when the model works, no.
    pub(crate) async fn recoverable(&self, ws: &Path, cmd: &str) -> bool {
        let Some(targets) = approve::recover::rm_targets(cmd) else {
            return false;
        };
        if self.work_log_failed {
            return false;
        }
        let Ok(windows) = self.work_log.windows() else {
            return false;
        };
        let ws = ws.to_path_buf();
        tokio::task::spawn_blocking(move || {
            let model_wrote =
                |p: &Path| !crate::shell::written_in(&[p.to_path_buf()], &windows).is_empty();
            approve::recover::recoverable_here(&ws, &targets, &model_wrote)
        })
        .await
        .unwrap_or(false)
    }

    /// The rules file this chat's network decisions read and "always"
    /// writes: viy's own (kb d090).
    fn rules_path(&self) -> PathBuf {
        self.places.config_dir.join(approve::RULES_FILE)
    }

    /// `Ok` when run_shell can sandbox here, else why not (rp's
    /// `_auto_ready`); bwrap is probed once per chat.
    pub(crate) async fn auto_ready(&mut self) -> Result<(), String> {
        if self.sandbox_check.is_none() {
            self.sandbox_check = Some(sandbox::available(&self.sandbox_host()).await);
        }
        if let Some(Err(why)) = &self.sandbox_check {
            return Err(why.clone());
        }
        let rules = self.rules_path();
        match viy_tools::guard::workspace_problem(&self.places.workspace, &self.places.home, &rules)
        {
            Some(why) => Err(why),
            None => Ok(()),
        }
    }

    pub(crate) fn sandbox_host(&self) -> sandbox::Host {
        sandbox::Host {
            view: self.host_view.clone(),
            ..sandbox::Host::new(self.places.home.clone(), self.files.clients.clone())
        }
    }

    /// This chat's views of the machine, scanned once (kb d195): the home
    /// and toolchains walked off the async thread, for at most
    /// [`HOST_VIEW_DEADLINE`]. A walk that does not finish leaves only the
    /// toolchains view, and the chat is told why, once.
    pub(crate) async fn ensure_host_view(&mut self, ctx: &TurnContext) {
        if self.host_view.is_some() {
            return;
        }
        let mounts: Vec<std::path::PathBuf> = viy_tools::mounts::mount_table()
            .into_iter()
            .map(|v| v.target)
            .collect();
        let caches = sandbox::view::workspace_caches(
            &self.places.state_dir.join("sandbox-cache"),
            &self.places.workspace,
        );
        let base = sandbox::HostView::base(
            &self.places.home,
            &self.places.guarded,
            &mounts,
            caches,
            std::env::var_os("PATH").as_deref(),
        );
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let walking = {
            let mut v = base.clone();
            let stop = Arc::clone(&stop);
            tokio::task::spawn_blocking(move || {
                v.walk(&stop);
                v
            })
        };
        let scanned = match tokio::time::timeout(HOST_VIEW_DEADLINE, walking).await {
            Ok(Ok(v)) => v,
            // Given up (a hung mount, a huge home) or failed: the base,
            // which does not offer the host view.
            _ => {
                stop.store(true, std::sync::atomic::Ordering::Relaxed);
                base
            }
        };
        self.tracer.event(
            "host_view",
            json!({"ms": u64::try_from(scanned.scan.as_millis()).unwrap_or(u64::MAX),
                   "complete": scanned.incomplete.is_none(),
                   "hidden_dirs": scanned.hide_dirs.len(),
                   "hidden_files": scanned.hide_files.len(),
                   "toolchains": scanned.toolchains.len()}),
        );
        if let Some(why) = scanned.incomplete {
            notice(
                ctx,
                NoticeLevel::Warn,
                "run_shell",
                format!(
                    "  {}: commands without network see only the workspace and the toolchains \
                     in this chat",
                    why.why()
                ),
            );
        }
        self.host_view = Some(Arc::new(scanned));
    }

    /// The last three things the user asked, for the reviewer (rp's
    /// `_recent_user_requests`). A `!` command's record is not something
    /// the user asked: its output could argue for any command (kb d149).
    pub(crate) fn recent_user_requests(&self) -> Vec<String> {
        let text = |c: &Value| crate::shell::typed_parts(c).join(" ");
        let reqs: Vec<String> = self
            .messages
            .iter()
            .filter(|m| m["role"] == "user")
            .map(|m| text(&m["content"]))
            .chain(self.turn_user.as_ref().map(text))
            .filter(|r| !r.trim().is_empty())
            .collect();
        reqs[reqs.len().saturating_sub(3)..].to_vec()
    }

    /// One refusal more in a row; three stop the turn (rp's
    /// `_count_denial`).
    pub(crate) fn count_denial(&mut self) {
        self.denials += 1;
        if self.denials >= approve::MAX_CONSECUTIVE_DENIALS {
            self.abort_turn = Some(format!("{} requests in a row were refused", self.denials));
        }
    }

    /// The results of one round's calls, in order (rp's `_run_tool_calls`):
    /// a batch that only reads (`_parallel_ok`) side by side, the rest one
    /// by one. Each result is shown to the turn monitor, which may add a
    /// note when the model repeats itself.
    pub(crate) async fn run_tool_calls(
        &mut self,
        ctx: &TurnContext,
        calls: &[ToolCall],
    ) -> Vec<String> {
        let results = if self.abort_turn.is_none() && self.parallel_ok(calls) {
            self.run_parallel(ctx, calls).await
        } else {
            let mut out = Vec::with_capacity(calls.len());
            for c in calls {
                out.push(self.call_one(ctx, c).await);
            }
            out
        };
        calls
            .iter()
            .zip(results)
            .map(|(c, (payload, secs))| {
                match self
                    .monitor
                    .as_mut()
                    .and_then(|m| m.on_tool(&c.name, &c.arguments, &payload, secs))
                {
                    Some(note) => crate::trace::with_note(&payload, &note),
                    None => payload,
                }
            })
            .collect()
    }

    /// Whether a batch runs side by side (rp's `_parallel_ok`): two or more
    /// calls, every one of them only reading. rp also kept a batch serial
    /// when a call would ask (a secret file, a fetch), since its threads
    /// cannot ask; viy queues those questions instead (kb d181).
    pub(crate) fn parallel_ok(&self, calls: &[ToolCall]) -> bool {
        self.parallel_tools && calls.len() >= 2 && calls.iter().all(|c| parallel_safe(&c.name))
    }

    /// A read-only batch side by side (rp's thread pool): the file tools on
    /// blocking threads, their results and what they read taken in call
    /// order. A call that would ask (a secret file, a fetch that asks) and
    /// the web calls run one by one afterwards, in call order, so their
    /// questions come one at a time, oldest first (kb d181). Once the turn
    /// is stopped (a third refusal), every later call's result is "not run",
    /// a read that ran in the batch included, as one by one it would not
    /// have run.
    pub(crate) async fn run_parallel(
        &mut self,
        ctx: &TurnContext,
        calls: &[ToolCall],
    ) -> Vec<(String, f64)> {
        let batch = Instant::now();
        for c in calls {
            begin_call(ctx, c);
        }
        let files = Arc::new(self.files.clone());
        let tools_on = self.tools_on;
        let runs = calls.iter().map(|c| {
            let files = Arc::clone(&files);
            let (name, arguments) = (c.name.clone(), c.arguments.clone());
            async move {
                let started = Instant::now();
                let got = quiet_call(files, name, &arguments, tools_on).await;
                // A read's own time, not the time until its result is taken
                // (an earlier call may have stopped to ask meanwhile).
                (got, started, started.elapsed())
            }
        });
        let results = futures_util::future::join_all(runs).await;
        let mut out = Vec::with_capacity(calls.len());
        for (c, (got, mut started, took)) in calls.iter().zip(results) {
            let mut took = Some(took);
            let (result, card) = match got {
                // Read, but after the stop: withheld, and not counted for
                // the write guard, since the model never sees it.
                Some(_) if self.abort_turn.is_some() => (
                    json!({"error": "not run: the turn was stopped"}),
                    Card::default(),
                ),
                Some((result, card, seen)) => {
                    if let Some((path, sha1)) = seen {
                        self.files.remember_read(path, sha1);
                    }
                    (result, card)
                }
                // A call that would ask, or a web call, after the batch's
                // reads: timed from its own start, and not run once a third
                // refusal stopped the turn.
                None if self.abort_turn.is_some() => (
                    json!({"error": "not run: the turn was stopped"}),
                    Card::default(),
                ),
                None => {
                    started = Instant::now();
                    took = None;
                    self.dispatch(ctx, c).await
                }
            };
            let took = took.unwrap_or_else(|| started.elapsed());
            out.push((
                self.end_call(ctx, c, &result, card, took),
                took.as_secs_f64(),
            ));
        }
        let round2 = |x: f64| (x * 100.0).round() / 100.0;
        self.tracer.event(
            "parallel_batch",
            json!({
                "turn": self.turn_n,
                "calls": calls.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(),
                "secs": round2(batch.elapsed().as_secs_f64()),
                "sum_secs": round2(out.iter().map(|(_, s)| s).sum::<f64>()),
            }),
        );
        out
    }

    /// One call's result and its seconds (rp's `_call_one`): not run once
    /// the turn is stopped, else run and defused.
    async fn call_one(&mut self, ctx: &TurnContext, c: &ToolCall) -> (String, f64) {
        if self.abort_turn.is_some() {
            // Every call still needs a result or the history is malformed.
            return (
                json!({"error": "not run: the turn was stopped"}).to_string(),
                0.0,
            );
        }
        let started = Instant::now();
        begin_call(ctx, c);
        let (result, card) = self.dispatch(ctx, c).await;
        let took = started.elapsed();
        (
            self.end_call(ctx, c, &result, card, took),
            took.as_secs_f64(),
        )
    }

    /// Shows a call's end and gives its result, defused.
    fn end_call(
        &self,
        ctx: &TurnContext,
        c: &ToolCall,
        result: &Value,
        card: Card,
        took: std::time::Duration,
    ) -> String {
        ctx.emit(EventMsg::ToolCallEnd(ToolCallEndEvent {
            call_id: c.id.clone(),
            status: status_of(result),
            detail: card.detail,
            duration_ms: u64::try_from(took.as_millis()).unwrap_or(u64::MAX),
            sandboxed: card.sandboxed,
            network: card.network,
        }));
        let payload = match result {
            // web_search's and fetch_url's text, fenced.
            Value::String(text) => text.clone(),
            other => other.to_string(),
        };
        self.defuse(ctx, &c.name, payload)
    }

    /// Every tool result passes here: text spelling a chat-control token
    /// would become that token and could end the tool result early or
    /// forge a turn, so those spellings are swapped for look-alikes (rp's
    /// `_defuse`).
    pub(crate) fn defuse(&self, ctx: &TurnContext, name: &str, payload: String) -> String {
        let (payload, n) = untrusted::neutralize(&payload);
        if n == 0 {
            return payload;
        }
        self.tracer
            .event("tokens_defused", json!({"tool": name, "n": n}));
        notice(
            ctx,
            NoticeLevel::Info,
            "defuse",
            format!(
                "  [{n} chat-control token spelling(s) in the {name} result shown as \u{2039}...\u{203a}]"
            ),
        );
        if payload.starts_with('{')
            && let Ok(Value::Object(mut d)) = serde_json::from_str::<Value>(&payload)
        {
            d.insert(
                "control_tokens_escaped".into(),
                json!(format!(
                    "{n} spelling(s) of chat-control tokens such as <|im_end|> or \
                     </tool_response> are shown with \u{2039} \u{203a} instead of < >. The source \
                     has < >. Do not write those lines back with write_file; edit around them, or \
                     change them with sed in run_shell."
                )),
            );
            return Value::Object(d).to_string();
        }
        payload
    }

    /// Routes one call to its tool (rp's `_dispatch_tool`).
    pub(crate) async fn dispatch(&mut self, ctx: &TurnContext, c: &ToolCall) -> (Value, Card) {
        let off = |name: &str| {
            (
                json!({"error": format!("the {name} tool is off")}),
                Card::default(),
            )
        };
        let name = c.name.as_str();
        match name {
            "web_search" | "fetch_url" if !self.search_on => off(name),
            "web_search" => self.run_search(ctx, &c.arguments).await,
            "fetch_url" if !self.fetch_on => off(name),
            "fetch_url" => self.run_fetch(ctx, &c.arguments).await,
            "explore" if !(self.tools_on && self.explore_on) => off(name),
            "explore" => (self.run_explore(ctx, &c.arguments).await, Card::default()),
            "ask_claude" if !self.consult_available() => off(name),
            "ask_claude" => (self.run_consult(ctx, &c.arguments).await, Card::default()),
            "find_tool" if !(self.tools_on && self.toolbox_on) => off(name),
            "find_tool" => {
                let out = match parse_args(&c.arguments) {
                    Ok(args) => crate::toolbox::run_find(&args, &self.live_toolbox()),
                    Err(e) => e,
                };
                (out, Card::default())
            }
            // Offered with build tools and a skill in the catalogue. A
            // skill's text is the user's (kb d183): not fenced, no taint.
            "load_skill" if !(self.tools_on && !self.skills_snap.is_empty()) => off(name),
            "load_skill" => {
                let out = match parse_args(&c.arguments) {
                    Ok(args) => crate::skills::run_load(&self.live_skills(), &args),
                    Err(e) => e,
                };
                (out, Card::default())
            }
            _ if build::NAMES.contains(&name) => {
                if !self.tools_on {
                    let e = format!("the {name} tool is off; enable it with /tools on");
                    return (json!({"error": e}), Card::default());
                }
                let args = match parse_args(&c.arguments) {
                    Ok(a) => a,
                    Err(e) => return (e, Card::default()),
                };
                match name {
                    "write_file" | "read_file" => {
                        let out = if name == "write_file" {
                            let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
                            self.write_file(ctx, &c.id, &args, &stamp).await
                        } else {
                            self.files.read_file(&args, ctx).await
                        };
                        // A declined protected write or secret read counts
                        // toward the three refusals, as rp's `_guard_path`.
                        if out.refused {
                            self.count_denial();
                        }
                        (out.result, Card::files())
                    }
                    "list_dir" => (self.files.list_dir(&args).result, Card::files()),
                    _ => self.run_shell(ctx, &c.id, &args).await,
                }
            }
            _ => (
                json!({"error": format!("unknown tool {name}")}),
                Card::default(),
            ),
        }
    }

    /// rp's `_tool_run_shell`.
    pub(crate) async fn run_shell(
        &mut self,
        ctx: &TurnContext,
        call_id: &str,
        args: &Map<String, Value>,
    ) -> (Value, Card) {
        let cmd = args
            .get("command")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        if cmd.is_empty() {
            return (json!({"error": "no command given"}), Card::default());
        }
        let ws = self.places.workspace.clone();
        // before the lent-host branch too: ssh runs in the workspace (rp mkdirs first)
        let _ = std::fs::create_dir_all(&ws);
        // A command for a server lent with /ssh runs there, by the client's
        // own ssh; another use of a lent host does not run at all.
        let lent = match viy_tools::remote::match_command(&cmd, &self.ssh_hosts) {
            Ok(lent) => lent.map(|(h, r)| (h.clone(), r)),
            Err(refused) => {
                notice(
                    ctx,
                    NoticeLevel::Warn,
                    "run_shell",
                    format!("  [not run] {refused}"),
                );
                return (
                    json!({"command": cmd, "error": format!("not run: {refused}")}),
                    Card::default(),
                );
            }
        };
        if let Some((host, rcmd)) = lent {
            return self.run_remote(ctx, call_id, &cmd, host, &rcmd).await;
        }
        // kb d195: the model asks to run it outside the sandbox.
        if args.get("sandbox_permissions").and_then(Value::as_str) == Some(ESCALATED) {
            return self.run_escalated(ctx, call_id, &cmd, args).await;
        }
        let need_net = wants_network(args.get("needs_network"));
        let ready = self.auto_ready().await;
        let boxed = ready.is_ok();
        let mut reason: Vec<NoticeEvent> = Vec::new();
        let say = |level, text: String| NoticeEvent {
            level,
            code: "run_shell".into(),
            message: text,
        };
        if let Err(why) = &ready {
            reason.push(say(
                NoticeLevel::Error,
                format!(
                    "  the sandbox is unavailable: {why}. Asking, and running unsandboxed if you \
                     say yes."
                ),
            ));
        }
        // The toolbox is read live, so a tool kept mid-chat runs at once.
        let kit = self.live_toolbox();
        for t in crate::toolbox::used_in(&cmd, &kit) {
            // A friendly name must not hide who wrote the code behind it.
            reason.push(say(
                NoticeLevel::Info,
                format!("  [toolbox] {}", crate::toolbox::label(t)),
            ));
        }
        let net = (boxed && need_net).then(|| sandbox::net_mode(&self.sandbox_net));
        let mut card = Card {
            detail: None,
            sandboxed: boxed,
            network: net.is_some(),
        };
        let policy = (net == Some(Net::Proxy)).then(|| {
            let allowed = self.web.allowed_hosts.iter().map(String::as_str);
            Policy::new(&cmd, allowed, &self.sandbox_net_allow)
        });
        let reach = policy.as_ref().map(Policy::describe);
        if let Some(reach) = &reach {
            reason.push(say(NoticeLevel::Info, format!("  network: {reach}")));
        } else if net == Some(Net::Host) {
            reason.push(say(
                NoticeLevel::Error,
                "  SANDBOX_NET=host: this command shares your machine's network and can reach \
                 your machine's services and the LAN"
                    .into(),
            ));
        }
        if !boxed {
            let question = Question {
                reason,
                ..Question::yes_no(Some(QuestionKind::Unsandboxed), "  run this command?")
            };
            if ctx.ask(&question).await != Answer::Yes {
                card.detail = Some("declined".into());
                return (
                    json!({"declined": true, "note": "the user declined to run this command"}),
                    card,
                );
            }
        } else {
            for r in reason {
                ctx.emit(EventMsg::Notice(r));
            }
            let rules = self.rules_path();
            let loaded = approve::load_rules(&rules);
            let rules_shown = rules.display().to_string();
            let taint = self.web_taint.clone();
            // kb d196: what the command can reach that nobody trusted.
            let untrusted = match net {
                Some(Net::Host) => Some("any host (SANDBOX_NET=host)".to_string()),
                Some(_) if taint.is_some() => {
                    self.note_user_urls();
                    policy
                        .as_ref()
                        .map(|p| p.untrusted_hosts(&self.web.user_hosts).join(", "))
                        .filter(|hosts| !hosts.is_empty())
                }
                _ => None,
            };
            // kb d197: deletes git can undo ask nothing.
            let recoverable_delete = approve::destructive_reason(&cmd, Some(&ws)).is_some()
                && self.recoverable(&ws, &cmd).await;
            let facts = Facts {
                command: &cmd,
                needs_network: need_net,
                workspace: &ws,
                web_taint: taint.as_deref(),
                untrusted_reach: untrusted.as_deref(),
                recoverable_delete,
                rules: &loaded,
                rules_path: &rules_shown,
            };
            let users = self.recent_user_requests();
            let endpoint = self.endpoint.clone();
            let mut hearing = ChatHearing {
                ctx,
                doctrines: self.places.doctrine_sources.clone(),
                review: Review {
                    network: reach.as_deref(),
                    private_git: self.private_git(),
                    ..Review::new(
                        &endpoint.base,
                        &endpoint.key,
                        &self.settings.model,
                        &users,
                        &cmd,
                        &ws,
                    )
                },
                http: endpoint.http.as_ref(),
                rules_path: &rules,
            };
            let decision = approve::decide(&facts, &mut hearing).await;
            if let Decision::Refuse(refusal) = decision {
                card.detail = Some(if refusal.get("denied").is_some() {
                    "denied".into()
                } else {
                    "declined".into()
                });
                self.count_denial();
                return (refusal, card);
            }
            self.denials = 0;
        }

        // The model's own repository, prepared on the chat's first command.
        let git_dir = if boxed {
            self.sandbox_git(ctx).await
        } else {
            None
        };
        let timeout = Duration::from_secs(self.shell_timeout);
        let proxy = policy.map(|p| Arc::new(Proxy::new(p)));
        let argv: [OsString; 3] = ["bash".into(), "-c".into(), cmd.clone().into()];
        let mut moved: Vec<(String, PathBuf)> = Vec::new();
        let mut failed_move = None;
        let ran = if boxed {
            let before = quarantine::autorun_snapshot(&ws);
            // A rw mount gets the workspace's quarantine; nothing new can
            // appear in a ro one.
            let rw: Vec<PathBuf> = self
                .files
                .mounts
                .iter()
                .filter(|m| m.rw)
                .map(|m| m.path.clone())
                .collect();
            let before_rw: Vec<_> = rw.iter().map(|p| quarantine::autorun_snapshot(p)).collect();
            let tmp = match self.sandbox_tmp.path() {
                Ok(p) => Some(p.to_path_buf()),
                Err(e) => {
                    return (
                        json!({"command": cmd, "error": format!("no /tmp for the sandbox: {e}")}),
                        card,
                    );
                }
            };
            let mounts = self.files.mounts.clone();
            let project = self.places.project_dir.clone();
            let ro = if kit.is_empty() {
                Vec::new()
            } else {
                self.places.toolbox.mount_dirs()
            };
            let path_extra = crate::toolbox::path_dirs(&kit);
            // kb d195: offline the machine read-only, with network the
            // workspace and the toolchains.
            self.ensure_host_view(ctx).await;
            let jail = Jail {
                net: net.unwrap_or(Net::Off),
                view: if net.is_some() {
                    sandbox::View::Toolchains
                } else {
                    sandbox::View::Host
                },
                tmp_dir: tmp.as_deref(),
                ro_paths: &ro,
                path_extra: &path_extra,
                mounts: &mounts,
                git_dir: git_dir.as_deref(),
                ..Jail::new(&ws, &project)
            };
            let egress = proxy.clone().map(|p| p as Arc<dyn sandbox::Egress>);
            let launcher = self.sandbox_launcher;
            let ran = sandbox::run_with(
                &self.sandbox_host(),
                &jail,
                &argv,
                timeout,
                egress,
                launcher,
            )
            .await;
            let dest = self
                .places
                .quarantine_dir
                .join(chrono::Local::now().format("%Y%m%d-%H%M%S").to_string());
            let new = quarantine::autorun_new(&before, &quarantine::autorun_snapshot(&ws));
            if !new.is_empty() {
                let (m, f) = quarantine::quarantine(&new, &ws, &dest);
                moved.extend(m);
                failed_move = f;
            }
            for (i, (root, old)) in rw.iter().zip(&before_rw).enumerate() {
                let new = quarantine::autorun_new(old, &quarantine::autorun_snapshot(root));
                if !new.is_empty() {
                    // A folder of its own per mount: the same name made in
                    // the workspace and a mount must not collide.
                    let dest = dest.join(format!("mount-{}", i + 1));
                    let (m, f) = quarantine::quarantine(&new, root, &dest);
                    moved.extend(
                        m.into_iter()
                            .map(|(r, d)| (root.join(r).display().to_string(), d)),
                    );
                    failed_move = failed_move.or(f);
                }
            }
            ran
        } else {
            let mut env: Vec<(OsString, OsString)> = std::env::vars_os().collect();
            if !kit.is_empty() {
                let base = std::env::var_os("PATH").unwrap_or_default();
                let path = crate::toolbox::with_path(&base, &kit);
                env.retain(|(k, _)| k != "PATH");
                env.push(("PATH".into(), path));
            }
            run_unsandboxed(&argv, &ws, env, timeout).await
        };
        let ran = match ran {
            Ok(r) => r,
            Err(e) => {
                card.detail = Some("failed".into());
                return (
                    json!({"command": cmd, "error": format!("run_shell failed: {e}")}),
                    card,
                );
            }
        };

        let limit = self.files.max_output;
        let out = files::clip(&ran.stdout, limit);
        let err = files::clip(&ran.stderr, limit);
        for chunk in [&out, &err] {
            if !chunk.trim().is_empty() {
                ctx.emit(EventMsg::ToolCallOutputDelta(ToolCallOutputDeltaEvent {
                    call_id: call_id.to_string(),
                    chunk: chunk.trim_end().to_string(),
                }));
            }
        }
        if need_net || !boxed && NET_CMD.is_match(&cmd) {
            self.taint("a network command's output".into());
        }
        if let Some(why) = ran.net_error {
            notice(
                ctx,
                NoticeLevel::Error,
                "run_shell",
                format!("  [network unavailable] {why}"),
            );
            self.tracer
                .event("egress_setup_failed", json!({"reason": why}));
            card.detail = Some("network unavailable".into());
            return (
                json!({"command": cmd, "exit_code": null, "timed_out": false, "error": why,
                       "stdout": out, "stderr": err}),
                card,
            );
        }
        card.detail = Some(if ran.timed_out {
            "timed out".into()
        } else {
            format!("exit {}", ran.exit_code.unwrap_or(-1))
        });
        let mut result = json!({"command": cmd, "exit_code": ran.exit_code,
                                "timed_out": ran.timed_out, "stdout": out, "stderr": err});
        if let Some(proxy) = &proxy {
            result["network"] = report_egress(ctx, &self.tracer, proxy, &ran).into();
        }
        if !moved.is_empty() {
            self.report_quarantine(ctx, &moved);
            result["quarantined"] = json!(moved.iter().map(|(r, _)| r).collect::<Vec<_>>());
            result["quarantine_note"] = json!(
                "these were moved out of the workspace: git repositories, editor and viy \
                 config can run code outside the sandbox. Do not recreate them."
            );
        }
        if let Some((path, e)) = failed_move {
            notice(
                ctx,
                NoticeLevel::Error,
                "quarantine",
                format!("  [quarantine failed] {}: {e}", path.display()),
            );
            result["error"] = json!(format!(
                "could not move {} out of the workspace: {e}",
                self.files.ws_rel(&path)
            ));
        }
        if boxed
            && git_dir.is_none()
            && let Some(why) = self.sandbox_git_failed()
            && GIT_WORD.is_match(&cmd)
        {
            result["git_note"] = json!(format!(
                ".git was read-only for this command: your own repository is unavailable ({why})"
            ));
        }
        let failed = !matches!(ran.exit_code, Some(0) | None);
        if boxed
            && !need_net
            && failed
            && (NET_ERROR.is_match(&ran.stderr) || NET_CMD.is_match(&cmd))
        {
            result["hint"] = json!(
                "this ran without network access. If it needs the internet, call run_shell \
                 again with needs_network=true."
            );
        }
        // A hidden dot-folder reads as missing.
        let home_dot = format!("{}/.", self.places.home.display());
        let hidden_read = ran.stderr.contains("No such file or directory")
            && (cmd.contains("~/.") || cmd.contains("$HOME/.") || cmd.contains(&home_dot));
        if boxed
            && failed
            && result.get("hint").is_none()
            && (SANDBOX_ERROR.is_match(&ran.stderr) || hidden_read)
        {
            result["hint"] = json!(ESCALATE_HINT);
        }
        if self.search_on && self.fetch_on && result.get("hint").is_none() && reads_a_page(&cmd) {
            result["hint"] = json!(
                "to read a web page, call fetch_url: clean text, paged, and no network approval."
            );
        }
        (result, card)
    }

    /// A command the model asked to run outside the sandbox (kb d195, Codex's
    /// `require_escalated`): asked of the user with the model's
    /// justification, in every chat mode; or, with no untrusted text in the
    /// chat, run by the user's `unsandboxed-allow` rule unless it is
    /// destructive or runs a file the model changed. It runs as a `!`
    /// command does, without the environment's keys and tokens; its output
    /// is masked and fenced, and taints the chat.
    async fn run_escalated(
        &mut self,
        ctx: &TurnContext,
        call_id: &str,
        cmd: &str,
        args: &Map<String, Value>,
    ) -> (Value, Card) {
        let ws = self.places.workspace.clone();
        let mut card = Card {
            detail: None,
            sandboxed: false,
            network: true,
        };
        let justification = super::web::one_line(
            args.get("justification")
                .and_then(Value::as_str)
                .unwrap_or_default(),
        );
        let proposed: Option<Vec<String>> = args
            .get("prefix_rule")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .filter(|p: &Vec<String>| !p.is_empty());
        // The user must see all of what would run: nothing hidden or cut.
        let refuse = if untrusted::clean(cmd) != cmd {
            Some(
                "the command holds invisible or control characters, which the question could not show",
            )
        } else if cmd.chars().count() > ESCALATED_SHOWN {
            Some(
                "the command is too long to show in full; put it in a script in the workspace and run that",
            )
        } else {
            None
        };
        if let Some(why) = refuse {
            card.detail = Some("refused".into());
            return (
                json!({"command": cmd, "error": format!("not run outside the sandbox: {why}")}),
                card,
            );
        }
        let changed = self.changed_files_run(cmd).await;
        let taint = self.web_taint.clone();
        // It runs on the host: a delete in /tmp is the host's (rp's rule:
        // the sandbox's workspace only for a sandboxed command). A delete git
        // can undo is none (kb d197).
        let destructive = match approve::destructive_reason(cmd, None) {
            Some(_) if self.recoverable(&ws, cmd).await => None,
            other => other,
        };
        // The toolbox's tools, by name: labelled, and on its PATH.
        let kit = self.live_toolbox();
        let labels: Vec<String> = crate::toolbox::used_in(cmd, &kit)
            .into_iter()
            .map(|t| format!("  [toolbox] {}", crate::toolbox::label(t)))
            .collect();
        let rules_path = self.rules_path();
        let rules = approve::load_rules_for(&rules_path, approve::UNSANDBOXED_ALLOW);
        let by_rule = taint.is_none()
            && changed.is_none()
            && destructive.is_none()
            && approve::rules_allow_net(cmd, &rules);
        // kb d198: the user said yes to this command for this chat; with
        // untrusted text in it, only while the workspace is as its last run
        // left it.
        let roots: Vec<PathBuf> = std::iter::once(ws.clone())
            .chain(
                self.files
                    .mounts
                    .iter()
                    .filter(|m| m.rw)
                    .map(|m| m.path.clone()),
            )
            .collect();
        let chat_ok = destructive.is_none() && self.this_chat_ok(cmd, &roots).await;
        let mut for_chat = false;
        let mut walked = Walked::Unchanged;
        if !by_rule
            && chat_ok
            && let Some(since) = self.for_chat.get(cmd).map(|a| a.since)
        {
            if taint.is_some() {
                let roots = roots.clone();
                walked = tokio::task::spawn_blocking(move || changed_since(&roots, since))
                    .await
                    .unwrap_or(Walked::Unknown);
            }
            for_chat = walked == Walked::Unchanged;
        }
        let line = |level, text: String| NoticeEvent {
            level,
            code: "run_shell".into(),
            message: text,
        };
        if by_rule {
            notice(
                ctx,
                NoticeLevel::Info,
                "run_shell",
                format!(
                    "  outside the sandbox: allowed by your rule in {}",
                    rules_path.display()
                ),
            );
        } else if for_chat {
            notice(ctx, NoticeLevel::Info, "run_shell", FOR_CHAT_SAID);
        } else {
            let prefixes = approve::unsandboxed_prefixes(cmd, proposed.as_deref());
            let prompt = "  run it outside the sandbox?";
            let mut q = match &prefixes {
                Some(_) => Question::yes_no_always(Some(QuestionKind::Unsandboxed), prompt),
                None => Question::yes_no(Some(QuestionKind::Unsandboxed), prompt),
            };
            // Only the user answers: it runs as them, with their files and
            // network (kb d195: never the reviewer; of the chat modes only
            // yolo, the user's own choice, kb d200).
            q.always_waits = true;
            // Never for a destructive command (rp's rule for "always"), nor
            // one that runs code it does not name (kb d198).
            q.this_chat = chat_ok;
            q.reason.push(line(
                NoticeLevel::Warn,
                "  [outside the sandbox] the model asks to run this as you, with your files and \
                 network:"
                    .into(),
            ));
            for l in cmd.lines() {
                q.reason.push(line(
                    NoticeLevel::Info,
                    format!("    {}", untrusted::terminal_safe(l, None)),
                ));
            }
            for l in &labels {
                q.reason.push(line(NoticeLevel::Info, l.clone()));
            }
            if !justification.is_empty() {
                q.reason.push(line(
                    NoticeLevel::Info,
                    format!(
                        "  the model says: {}",
                        untrusted::terminal_safe(&justification, Some(300))
                    ),
                ));
            }
            if let Some(why) = &destructive {
                q.reason.push(line(
                    NoticeLevel::Warn,
                    format!("  looks destructive: {why}"),
                ));
            }
            if let Some((files, unknown)) = &changed {
                q.reason.push(line(
                    NoticeLevel::Warn,
                    crate::chat::user_shell::changed_files_message(&ws, files, unknown.as_deref()),
                ));
            }
            if let Some(taint) = &taint {
                q.reason.push(line(
                    NoticeLevel::Warn,
                    format!(
                        "  untrusted text is in this chat ({taint}): a page may be what asked for \
                         this, and your unsandboxed-allow rules are not used"
                    ),
                ));
            }
            if let Some(p) = &prefixes {
                let shown: Vec<String> = p.iter().map(|w| w.join(" ")).collect();
                q.reason.push(line(
                    NoticeLevel::Info,
                    format!("  always saves: unsandboxed-allow {}", shown.join(", ")),
                ));
            }
            match walked {
                Walked::Changed => q
                    .reason
                    .push(line(NoticeLevel::Warn, FOR_CHAT_LAPSED.into())),
                Walked::Unknown => q
                    .reason
                    .push(line(NoticeLevel::Warn, FOR_CHAT_UNKNOWN.into())),
                Walked::Unchanged => {}
            }
            if q.this_chat {
                q.reason
                    .push(line(NoticeLevel::Info, THIS_CHAT_SAID.into()));
            }
            match ctx.ask(&q).await {
                Answer::Yes => {}
                Answer::ThisChat if q.this_chat => for_chat = true,
                Answer::Always if prefixes.is_some() => {
                    for p in prefixes.into_iter().flatten() {
                        if rules.contains(&p) {
                            continue;
                        }
                        let said =
                            match approve::add_rule_as(&rules_path, approve::UNSANDBOXED_ALLOW, &p)
                            {
                                Ok(()) => format!("  saved: unsandboxed-allow {}", p.join(" ")),
                                Err(e) => format!(
                                    "  could not save unsandboxed-allow {}: {e}",
                                    p.join(" ")
                                ),
                            };
                        notice(ctx, NoticeLevel::Info, "run_shell", said);
                    }
                }
                _ => {
                    self.count_denial();
                    card.detail = Some("declined".into());
                    return (
                        json!({"command": cmd, "declined": true,
                               "note": "the user declined to run this outside the sandbox"}),
                        card,
                    );
                }
            }
        }
        self.denials = 0;
        let timeout = Duration::from_secs(self.shell_timeout);
        let base = self
            .command_paths()
            .await
            .last()
            .cloned()
            .unwrap_or_default();
        let path = if kit.is_empty() {
            base
        } else {
            crate::toolbox::with_path(&base, &kit)
        };
        let ran = self.run_for_model_unsandboxed(cmd, timeout, path).await;
        if for_chat {
            // What it changed itself does not count against it.
            let since = SystemTime::now();
            self.for_chat.insert(cmd.to_string(), ForChat { since });
        }
        let ran = match ran {
            Ok(r) => r,
            Err(e) => {
                card.detail = Some("failed".into());
                return (
                    json!({"command": cmd, "error": format!("run_shell failed: {e}")}),
                    card,
                );
            }
        };
        let limit = self.files.max_output;
        let redactor = viy_config::redact::Redactor::from_config(&self.cfg);
        // Masked as the model's copy is: the terminal and `viy exec --json`
        // see it too, and it may have read anything.
        let out = redactor.text(&files::clip(&ran.stdout, limit));
        let err = redactor.text(&files::clip(&ran.stderr, limit));
        for chunk in [&out, &err] {
            if !chunk.trim().is_empty() {
                ctx.emit(EventMsg::ToolCallOutputDelta(ToolCallOutputDeltaEvent {
                    call_id: call_id.to_string(),
                    chunk: untrusted::clean(chunk.trim_end()),
                }));
            }
        }
        self.tracer.event(
            "escalated",
            json!({"by_rule": by_rule, "exit_code": ran.exit_code, "timed_out": ran.timed_out}),
        );
        // Outside the sandbox it may have read anything: what it printed is
        // outside text, its secrets masked, fenced as data.
        self.taint("the output of a command run outside the sandbox".into());
        let fence = |text: &str| -> Result<String, ()> {
            if text.trim().is_empty() {
                return Ok(String::new());
            }
            let nonce = untrusted::nonce().map_err(|_| ())?;
            Ok(untrusted::wrap(text, &nonce))
        };
        let (Ok(out), Ok(err)) = (fence(&out), fence(&err)) else {
            card.detail = Some("failed".into());
            return (
                json!({"command": cmd, "exit_code": ran.exit_code,
                       "error": "no randomness for the untrusted fence: the output is withheld"}),
                card,
            );
        };
        card.detail = Some(if ran.timed_out {
            "timed out".into()
        } else {
            format!("exit {}", ran.exit_code.unwrap_or(-1))
        });
        (
            json!({"command": cmd, "sandboxed": false, "exit_code": ran.exit_code,
                   "timed_out": ran.timed_out, "stdout": out, "stderr": err}),
            card,
        )
    }

    /// The workspace as the project sees it (rp's `_ws_rel_root`).
    fn ws_rel_root(&self) -> String {
        match self.places.workspace.strip_prefix(&self.places.project_dir) {
            Ok(rel) if rel.as_os_str().is_empty() => "./".into(),
            Ok(rel) => format!("{}/", rel.display()),
            Err(_) => self.places.workspace.display().to_string(),
        }
    }

    /// `/tools [on|off]` (rp's `_cmd_tools`).
    pub(crate) async fn tools_command(&mut self, ctx: &TurnContext, arg: &str) {
        let info = |text: String| notice(ctx, NoticeLevel::Info, "tools", text);
        let sub = arg
            .split_whitespace()
            .next()
            .unwrap_or_default()
            .to_lowercase();
        let mode = ctx.mode().name;
        match sub.as_str() {
            "" => {
                let state = if self.tools_on { "on" } else { "off" };
                info(format!(
                    "build tools {state}; mode {mode}; workspace {}",
                    self.ws_rel_root()
                ));
                let ready = match self.auto_ready().await {
                    Ok(()) => "ready".to_string(),
                    Err(why) => format!("UNAVAILABLE -- {why} (asking instead)"),
                };
                info(format!("  sandbox: {ready}"));
                info(format!("  rules: {}", self.rules_path().display()));
                if self.tools_on {
                    info(
                        "the model can write/read/list files there and run shell commands on this machine"
                            .into(),
                    );
                }
            }
            "on" => {
                self.tools_on = true;
                self.refresh_history_gauge(ctx);
                let _ = std::fs::create_dir_all(&self.places.workspace);
                info(format!(
                    "build tools on: write_file, read_file, list_dir, run_shell. workspace: {}; mode {mode}",
                    self.ws_rel_root()
                ));
                // No server to ask yet (a chat opened without a pod, kb
                // d041): the first turn asks, as when /tools on never ran.
                // A subscription takes them (kb d204, d206); the pod is
                // asked once back.
                if self.endpoint.base.is_empty() || self.on_subscription() {
                    return;
                }
                self.probed = true;
                match self.tools_supported().await {
                    (Some(false), note) => notice(
                        ctx,
                        NoticeLevel::Error,
                        "tools",
                        format!(
                            "  but {note}, so the model cannot call tools. Recreate the pod to pick up the parser: viy down && viy up."
                        ),
                    ),
                    (None, note) if !note.is_empty() => {
                        info(format!("  (couldn't verify tool support: {note})"));
                    }
                    _ => {}
                }
            }
            "off" => {
                self.tools_on = false;
                self.refresh_history_gauge(ctx);
                info("build tools off".into());
            }
            // Old muscle memory: the approval modes are gone.
            "ask" | "auto" | "yolo" => notice(
                ctx,
                NoticeLevel::Warn,
                "tools",
                "there is one approval now: every command runs in the sandbox and only risky ones ask. /mode auto answers some of those questions for you, /mode yolo all of them.",
            ),
            _ => notice(ctx, NoticeLevel::Warn, "tools", "usage: /tools [on|off]"),
        }
    }

    fn report_quarantine(&self, ctx: &TurnContext, moved: &[(String, PathBuf)]) {
        for (rel, dest) in moved {
            notice(
                ctx,
                NoticeLevel::Error,
                "quarantine",
                format!("  [quarantined] {rel} -> {}", dest.display()),
            );
        }
        notice(
            ctx,
            NoticeLevel::Info,
            "quarantine",
            "  (git repos, editor configs and .viy/ run code outside the sandbox, so new ones \
             are moved out)",
        );
    }
}

/// A command run on the host after the user said yes (rp's `run_process`
/// without `reap_group`): its own group, killed on timeout; what it leaves
/// running in the background outlives it.
async fn run_unsandboxed(
    argv: &[OsString],
    ws: &Path,
    env: Vec<(OsString, OsString)>,
    timeout: Duration,
) -> std::io::Result<sandbox::Ran> {
    let running = viy_exec::sandboxed::spawn(viy_exec::sandboxed::Spec {
        program: argv[0].clone(),
        args: argv[1..].to_vec(),
        cwd: ws.to_path_buf(),
        env,
        pass_fds: Vec::new(),
    })?;
    let done = running.finish(timeout, false).await;
    Ok(sandbox::Ran {
        exit_code: done.exit_code,
        timed_out: done.timed_out,
        stdout: done.stdout,
        stderr: done.stderr,
        net_error: None,
    })
}

/// Shows the proxy's `[net]` lines, traces its events and gives the
/// result's `network` entry with its hints (rp's `_report_egress`).
pub(crate) fn report_egress(
    ctx: &TurnContext,
    tracer: &crate::trace::Tracer,
    proxy: &Proxy,
    ran: &sandbox::Ran,
) -> Map<String, Value> {
    for line in proxy.lines() {
        let level = if line.starts_with("[net blocked]") || line.starts_with("[net failed]") {
            NoticeLevel::Warn
        } else {
            NoticeLevel::Info
        };
        let shown = untrusted::terminal_safe(&line, Some(600));
        notice(ctx, level, "run_shell", format!("  {shown}"));
    }
    for e in proxy.events() {
        tracer.event(e.kind, e.fields);
    }
    let mut rep = proxy.report();
    let blocked_host = rep
        .get("blocked")
        .and_then(Value::as_array)
        .is_some_and(|b| b.iter().any(|e| e["why"] == egress::NOT_ALLOWED));
    if blocked_host {
        rep.insert(
            "hint".into(),
            "write the host in the command if it is needed; it then goes through review (or to \
             the user)"
                .into(),
        );
    } else if proxy.total() == 0
        && !matches!(ran.exit_code, Some(0) | None)
        && DIRECT_NET_ERROR.is_match(&format!("{}\n{}", ran.stderr, ran.stdout))
    {
        rep.insert(
            "hint".into(),
            "this tool ignored HTTPS_PROXY: the sandbox has no direct route or DNS, only the \
             proxy in HTTPS_PROXY/HTTP_PROXY. Use the tool's proxy option or a tool that honours \
             it."
            .into(),
        );
    }
    rep
}

/// Whether a tool only reads, so a batch of such calls can run side by
/// side: rp's `PARALLEL_SAFE` (`build::PARALLEL_SAFE`, checked against
/// rpctl's list) and viy's own load_skill (kb d184).
pub(crate) fn parallel_safe(name: &str) -> bool {
    build::PARALLEL_SAFE.contains(&name) || name == "load_skill"
}

/// Shows a call starting.
fn begin_call(ctx: &TurnContext, c: &ToolCall) {
    let args = parse_args(&c.arguments).unwrap_or_default();
    ctx.emit(EventMsg::ToolCallBegin(ToolCallBeginEvent {
        call_id: c.id.clone(),
        tool: c.name.clone(),
        summary: summary(&c.name, &args),
    }));
}

/// One call of a parallel batch, as [`Chat::dispatch`] answers it but with
/// no question: `None` when the read would ask, and must run on its own.
/// What read_file read comes along, for the write guard.
async fn quiet_call(
    files: Arc<files::FileTools>,
    name: String,
    arguments: &str,
    tools_on: bool,
) -> Option<(Value, Card, Option<(PathBuf, String)>)> {
    if !build::NAMES.contains(&name.as_str()) {
        // web_search, fetch_url and explore hold the chat's web state, and
        // find_tool and load_skill read the chat's folders: run one by one
        // after the batch's reads, in call order.
        return None;
    }
    if !tools_on {
        let e = format!("the {name} tool is off; enable it with /tools on");
        return Some((json!({"error": e}), Card::default(), None));
    }
    let args = match parse_args(arguments) {
        Ok(a) => a,
        Err(e) => return Some((e, Card::default(), None)),
    };
    let read = tokio::task::spawn_blocking(move || {
        if name == "read_file" {
            files
                .read_quietly(&args)
                .map(|(out, seen)| (out.result, seen))
        } else {
            Some((files.list_dir(&args).result, None))
        }
    })
    .await;
    match read {
        Ok(Some((result, seen))) => Some((result, Card::files(), seen)),
        Ok(None) => None,
        Err(e) => Some((
            json!({"error": format!("the read failed: {e}")}),
            Card::files(),
            None,
        )),
    }
}

/// What the tool card shows besides the status.
#[derive(Debug, Default)]
pub(crate) struct Card {
    pub(crate) detail: Option<String>,
    pub(crate) sandboxed: bool,
    pub(crate) network: bool,
}

impl Card {
    fn files() -> Self {
        Self::default()
    }
}

// Tested through the chat: chat_tests.rs, and the phase-4 scenarios.
