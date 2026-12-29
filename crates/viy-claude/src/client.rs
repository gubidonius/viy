//! [`Subscription`]: Chat Completions requests answered by Claude Code
//! processes, one per history (kb d206).
//!
//! A request goes to the process whose history it extends ([`Live`]):
//! after a finished turn, the user's new messages go in on stdin and start
//! the next; while the model waits for tool results, they go to the held
//! MCP calls and its turn goes on. Any other history starts a process
//! seeded with it: everything up to the last reply as a session file it
//! resumes (kb f211), the messages after that on stdin (assistant messages
//! on stdin are reordered, kb f212).
//!
//! The reply is read from Claude Code's stream events until the model
//! stops for tool calls (`stop_reason: "tool_use"`), which end the round
//! with `finish_reason: "tool_calls"` while the process waits in the pool,
//! or until the turn's `result`.
//!
//! Fail closed: a tool or block of Claude Code's own, a call the model did
//! not make, a permission request, or a process that would use anything
//! but the profile's claude.ai sign-in stops the process, and the request
//! fails with nothing of it used.

use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::PoisonError;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
use std::time::Instant;

use rand::TryRngCore as _;
use rand::rngs::OsRng;
use serde_json::Value;
use serde_json::json;
use tokio::net::UnixListener;
use tokio::sync::Semaphore;
use tokio::sync::mpsc;
use viy_http::BoxFuture;
use viy_http::HttpClient;
use viy_http::HttpError;
use viy_http::Method;
use viy_http::Request;
use viy_http::Response;
use viy_reply::Call;
use viy_reply::Catalog;
use viy_reply::Failure;
use viy_reply::Mark;
use viy_reply::Model;
use viy_reply::Out;
use viy_reply::json_response;

use crate::convert;
use crate::convert::Parsed;
use crate::convert::Role;
use crate::home::Home;
use crate::home::Run;
use crate::home::SERVER;
use crate::home::SignedIn;
use crate::process::Event;
use crate::process::Pipes;
use crate::process::Proc;

/// Processes kept for later requests; the least recently used goes first.
/// Each is a Claude Code of a few hundred MB.
const MAX_PROCESSES: usize = 3;

/// The context window the chat is told of: the window Claude Code 2.1.337
/// gives the models its aliases pick on a subscription (Opus 5.5, Sonnet
/// 5.5, Haiku 5.5, Fable 5.2), 1M tokens each (kb f221). What Claude Code
/// adds (its system lines, the environment message) is in the prompt
/// tokens each reply reports, so nothing is kept back for it.
pub const WINDOW: u64 = 1_000_000;

/// The full ids whose models hold less, by id prefix, the first that
/// matches: Claude Code 2.1.337's catalog gives Opus 4.6 and older,
/// Sonnet 4.6 and older, Haiku 4.5 and the Claude 3 models 200K without
/// their `[1m]` form, which `--model` is not given (kb f221).
const OLDER_WINDOWS: &[(&str, u64)] = &[
    ("claude-opus-4-7", WINDOW),
    ("claude-opus-4-8", WINDOW),
    ("claude-opus-4", 200_000),
    ("claude-sonnet-4", 200_000),
    ("claude-haiku-4", 200_000),
    ("claude-3", 200_000),
];

/// The models `/v1/models` lists and the pickers offer: Claude Code's
/// aliases, which it maps to the newest model of each family, the first
/// the default. Claude Code also takes its full model ids
/// (`claude-opus-5-5`), which [`catalog`] lets `/model` name.
pub const MODELS: &[&str] = &["opus", "sonnet", "haiku", "fable"];

/// The default effort: Claude Code's own default for its newest models.
const DEFAULT_EFFORT: &str = "high";

/// The efforts Claude Code takes (`--effort`).
pub const EFFORTS: &[&str] = &["low", "medium", "high", "xhigh", "max"];

/// Block types a reply may hold. Anything else is Claude Code or the API
/// acting on its own (a server tool, a web search).
const ALLOWED_BLOCKS: &[&str] = &["text", "thinking", "redacted_thinking", "tool_use"];

/// What a home that is not signed in says, before how to sign in.
const NOT_SIGNED_IN: &str = "Not signed in to Claude.";

/// How Claude Code starts the relay: this program with these arguments,
/// then the socket's path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Relay {
    pub program: PathBuf,
    pub args: Vec<String>,
}

/// Starts Claude Code: the installed one, or a test's fake.
pub(crate) trait Launch: Send + Sync + 'static {
    /// Who the home is signed in to Claude as; `None` when it is not
    /// signed in with a claude.ai subscription.
    fn signed_in(&self) -> BoxFuture<'_, Result<Option<SignedIn>, Failure>>;
    /// Claude Code with `args`, working in `cwd`.
    fn start(&self, args: Vec<String>, cwd: &Path) -> Result<Pipes, Failure>;
}

/// The chat on a Claude subscription, as an [`HttpClient`] (module docs).
#[derive(Clone)]
pub struct Subscription {
    inner: Arc<Inner>,
}

impl Subscription {
    /// The subscription of a profile signed in to in `home` (kb d205), run
    /// in `run`, its tools reached through `relay`; a sign-in that ended
    /// says to sign in again with `sign_in` (`/login` in a chat, `viy
    /// profile login claude me@x.com` at the terminal).
    pub fn new(home: Home, run: Run, relay: Relay, sign_in: impl Into<String>) -> Self {
        Self::with_launch(
            Box::new(ClaudeCode {
                home,
                run: run.clone(),
            }),
            run,
            relay,
            sign_in.into(),
        )
    }

    pub(crate) fn with_launch(
        launch: Box<dyn Launch>,
        run: Run,
        relay: Relay,
        sign_in: String,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                launch,
                run,
                relay,
                sign_in,
                gate: Semaphore::new(1),
                checked: Mutex::new(false),
                pool: Mutex::default(),
                started: AtomicU64::new(0),
            }),
        }
    }
}

impl HttpClient for Subscription {
    fn request(&self, request: Request) -> BoxFuture<'_, Result<Response, HttpError>> {
        let inner = Arc::clone(&self.inner);
        Box::pin(async move { inner.handle(request).await })
    }
}

struct Inner {
    launch: Box<dyn Launch>,
    run: Run,
    relay: Relay,
    /// The command that signs this profile in again.
    sign_in: String,
    /// One sign-in check at a time.
    gate: Semaphore,
    /// The sign-in was checked and is a claude.ai one.
    checked: Mutex<bool>,
    pool: Mutex<Vec<Live>>,
    started: AtomicU64,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Inner {
    async fn handle(self: Arc<Self>, request: Request) -> Result<Response, HttpError> {
        let path = request.url.split('?').next().unwrap_or_default();
        if request.method == Method::GET && path.ends_with("/v1/models") {
            return json_response(&models_list());
        }
        if request.method == Method::POST && path.ends_with("/v1/chat/completions") {
            let body = request.body.unwrap_or_default();
            return self.chat(&body).await;
        }
        Failure::new(404, format!("{path}: not found on the Claude route")).response()
    }

    fn not_signed_in(&self) -> Failure {
        Failure::new(
            401,
            format!("{NOT_SIGNED_IN} Sign in with: {}", self.sign_in),
        )
    }

    /// The home is signed in with a claude.ai subscription: asked of
    /// Claude Code once per chat.
    async fn check(&self) -> Result<(), Failure> {
        if *lock(&self.checked) {
            return Ok(());
        }
        let _one = self
            .gate
            .acquire()
            .await
            .map_err(|_| Failure::new(0, "the Claude route is closing"))?;
        if *lock(&self.checked) {
            return Ok(());
        }
        match self.launch.signed_in().await? {
            Some(_) => {
                *lock(&self.checked) = true;
                Ok(())
            }
            None => Err(self.not_signed_in()),
        }
    }

    async fn chat(self: Arc<Self>, body: &[u8]) -> Result<Response, HttpError> {
        let parsed = match serde_json::from_slice::<Value>(body)
            .map_err(|e| e.to_string())
            .and_then(|b| convert::parse(&b))
        {
            Ok(parsed) => parsed,
            Err(e) => return Failure::new(400, e).response(),
        };
        if let Err(f) = self.check().await {
            return f.response();
        }
        let live = match self.begin(&parsed) {
            Ok(live) => live,
            Err(f) => return f.response(),
        };
        let stream = parsed.stream;
        let (tx, rx) = mpsc::channel(256);
        tokio::spawn(Arc::clone(&self).drive(live, parsed, tx));
        viy_reply::respond(rx, stream, "Claude Code stopped mid-reply").await
    }

    /// Puts the request on a process and sets it going.
    fn begin(&self, parsed: &Parsed) -> Result<Live, Failure> {
        let Some(mut live) = self.take(parsed) else {
            return self.start(parsed);
        };
        let rest = &parsed.entries[live.marks.len()..];
        if live.waiting.is_empty() {
            let content: Vec<Value> = rest.iter().flat_map(|e| e.content.clone()).collect();
            live.proc.send(&convert::input(&content));
        } else {
            let mut calls = lock(&live.proc.calls);
            calls.tools_off = parsed.tools_off;
            for e in rest {
                if let Mark::Tool(id, _) = &e.mark {
                    calls.answer(id, convert::mcp_result(e));
                }
            }
            drop(calls);
            live.waiting.clear();
        }
        live.turn = true;
        live.marks = parsed.marks();
        Ok(live)
    }

    /// A new process holding the request's history, its turn begun.
    fn start(&self, parsed: &Parsed) -> Result<Live, Failure> {
        if !parsed.model.is_empty() && !known_model(&parsed.model) {
            return Err(Failure::new(
                400,
                format!(
                    "{}: not a Claude model ({}, or a full id such as claude-opus-5-5)",
                    parsed.model,
                    MODELS.join(", ")
                ),
            ));
        }
        let cut = convert::seeded(&parsed.entries);
        let rest = &parsed.entries[cut..];
        if rest.iter().all(|e| e.content.is_empty()) {
            let on_results = parsed
                .entries
                .last()
                .is_some_and(|e| matches!(e.mark, Mark::Tool(..)));
            return Err(if on_results {
                Failure::new(
                    502,
                    "the Claude Code process that held this turn is gone, and Claude Code cannot \
                     take a turn up at its tool results: send a message to go on",
                )
            } else {
                Failure::new(
                    400,
                    "the history ends with a reply: there is nothing for Claude to answer",
                )
            });
        }
        let local = |e: std::io::Error| Failure::new(0, format!("{}: {e}", self.run.dir.display()));
        self.run.prepare().map_err(local)?;
        let n = self.started.fetch_add(1, Ordering::Relaxed);
        let dir = self.run.process_dir(n).map_err(local)?;
        let socket = dir.join("mcp.sock");
        let listener = UnixListener::bind(&socket).map_err(local)?;
        let mut relay_args: Vec<Value> = self.relay.args.iter().map(|a| json!(a)).collect();
        relay_args.push(json!(socket.display().to_string()));
        let config = json!({"mcpServers": {SERVER: {
            "type": "stdio",
            "command": self.relay.program.display().to_string(),
            "args": relay_args,
        }}});
        let config_file = dir.join("mcp.json");
        std::fs::write(&config_file, config.to_string()).map_err(local)?;
        let mut args: Vec<String> = [
            "-p",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--verbose",
            "--include-partial-messages",
            "--no-session-persistence",
            "--tools",
            "",
            "--setting-sources",
            "",
            "--strict-mcp-config",
            "--disable-slash-commands",
            "--permission-mode",
            "dontAsk",
        ]
        .map(String::from)
        .into();
        // In a file: a system prompt can be longer than an argument may be.
        let system_file = dir.join("system.txt");
        std::fs::write(&system_file, &parsed.system).map_err(local)?;
        args.extend([
            "--mcp-config".into(),
            config_file.display().to_string(),
            "--allowedTools".into(),
            format!("mcp__{SERVER}"),
            "--system-prompt-file".into(),
            system_file.display().to_string(),
        ]);
        if !parsed.model.is_empty() {
            args.extend(["--model".into(), parsed.model.clone()]);
        }
        if let Some(effort) = parsed.effort.as_deref().filter(|e| EFFORTS.contains(e)) {
            args.extend(["--effort".into(), effort.to_string()]);
        }
        if cut > 0 {
            let mut bits = [0u8; 16];
            OsRng
                .try_fill_bytes(&mut bits)
                .map_err(|e| Failure::new(0, format!("no randomness: {e}")))?;
            let (a, b) = bits.split_at(8);
            let session = convert::uuid(
                u64::from_le_bytes(a.try_into().unwrap_or_default()),
                u64::from_le_bytes(b.try_into().unwrap_or_default()),
            );
            let file = dir.join(format!("{session}.jsonl"));
            let cwd = self.run.work_dir().display().to_string();
            let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
            let model = if parsed.model.is_empty() {
                "claude"
            } else {
                &parsed.model
            };
            let rows = convert::seed(&parsed.entries[..cut], &session, &cwd, model, &now);
            std::fs::write(&file, rows).map_err(local)?;
            args.extend(["--resume".into(), file.display().to_string()]);
        }
        let pipes = self.launch.start(args, &self.run.work_dir())?;
        let proc = Proc::new(pipes, listener, parsed.tools.clone(), dir);
        lock(&proc.calls).tools_off = parsed.tools_off;
        let content: Vec<Value> = rest.iter().flat_map(|e| e.content.clone()).collect();
        proc.send(&convert::input(&content));
        Ok(Live {
            proc,
            key: parsed.key,
            marks: parsed.marks(),
            waiting: Vec::new(),
            turn: true,
            used: Instant::now(),
        })
    }

    /// The pooled process that takes `parsed`, holding the most of it.
    fn take(&self, parsed: &Parsed) -> Option<Live> {
        let mut pool = lock(&self.pool);
        let best = pool
            .iter()
            .enumerate()
            .filter(|(_, live)| live.takes(parsed))
            .max_by_key(|(_, live)| live.marks.len())
            .map(|(i, _)| i)?;
        Some(pool.swap_remove(best))
    }

    fn put(&self, mut live: Live) {
        live.used = Instant::now();
        let evicted = {
            let mut pool = lock(&self.pool);
            pool.push(live);
            let mut out = Vec::new();
            while pool.len() > MAX_PROCESSES {
                // An idle process first, then the one used longest ago.
                let Some(i) = pool
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, l)| (!l.waiting.is_empty(), l.used))
                    .map(|(i, _)| i)
                else {
                    break;
                };
                out.push(pool.swap_remove(i));
            }
            out
        };
        drop(evicted);
    }

    /// Reads the process's events into `out` until the round ends.
    async fn drive(self: Arc<Self>, mut live: Live, parsed: Parsed, out: mpsc::Sender<Out>) {
        let mut round = Round::new(&parsed);
        loop {
            let event = tokio::select! {
                event = live.proc.events.recv() => event,
                // The chat stopped reading (Ctrl-C): the process goes.
                () = out.closed() => return,
            };
            let step = match event {
                Some(event) => round.event(event),
                None => Step::Fail(Failure::new(502, "Claude Code stopped")),
            };
            match step {
                Step::Go(outs) => {
                    for o in outs {
                        if out.send(o).await.is_err() {
                            return;
                        }
                    }
                }
                Step::Calls(ids, usage) => {
                    live.marks.push(Mark::Assistant(ids.clone()));
                    live.waiting = ids;
                    let done = Out::Done {
                        finish: "tool_calls",
                        usage,
                    };
                    if out.send(done).await.is_ok() {
                        self.put(live);
                    }
                    return;
                }
                Step::Finished(usage) => {
                    live.turn = false;
                    live.marks.push(Mark::Assistant(Vec::new()));
                    let done = Out::Done {
                        finish: "stop",
                        usage,
                    };
                    if out.send(done).await.is_ok() {
                        self.put(live);
                    }
                    return;
                }
                Step::Fail(failure) => {
                    let failure = if failure.status == 401 {
                        self.not_signed_in_because(&failure)
                    } else {
                        failure
                    };
                    let _ = out.send(Out::Fail(failure)).await;
                    return;
                }
            }
        }
    }

    /// A sign-in that ended mid-chat: checked again next time.
    fn not_signed_in_because(&self, failure: &Failure) -> Failure {
        *lock(&self.checked) = false;
        Failure::new(
            401,
            format!("{} ({})", self.not_signed_in().message, failure.message),
        )
    }
}

/// A process the chat continues.
struct Live {
    proc: Proc,
    /// The system prompt, tools, model and effort it was started with.
    key: u64,
    /// The chat's messages it holds.
    marks: Vec<Mark>,
    /// Tool calls handed to the chat, not yet answered: their ids.
    waiting: Vec<String>,
    /// A turn is under way: its input went in and its result has not come.
    turn: bool,
    used: Instant,
}

impl Live {
    /// Whether `parsed` continues this process: the same start, its history
    /// and then something new. While it waits on tool calls, exactly their
    /// results; after a finished turn, only the user's messages.
    fn takes(&self, parsed: &Parsed) -> bool {
        if self.key != parsed.key || self.proc.closed().is_some() {
            return false;
        }
        if !viy_reply::continues(&self.marks, &parsed.marks(), &self.waiting) {
            return false;
        }
        if !self.waiting.is_empty() {
            return true;
        }
        !self.turn
            && parsed.entries[self.marks.len()..]
                .iter()
                .all(|e| e.role == Role::User && !matches!(e.mark, Mark::Tool(..)))
    }
}

/// What one event does to the reply.
enum Step {
    Go(Vec<Out>),
    /// The model stopped for these tool calls.
    Calls(Vec<String>, Option<Value>),
    /// The turn ended; its last message's usage.
    Finished(Option<Value>),
    /// The request fails, and the process goes.
    Fail(Failure),
}

/// A content block being read.
enum Block {
    Text,
    Thinking,
    Tool {
        id: String,
        name: String,
        json: String,
    },
}

/// One round's state.
struct Round<'a> {
    parsed: &'a Parsed,
    alive: bool,
    blocks: Vec<(u64, Block)>,
    /// Thinking was read in this round, to set the next part apart.
    thought: bool,
    calls: Vec<String>,
    stop: Option<String>,
    input: Value,
    output: Value,
    usage: Option<Value>,
}

impl<'a> Round<'a> {
    fn new(parsed: &'a Parsed) -> Self {
        Self {
            parsed,
            alive: false,
            blocks: Vec::new(),
            thought: false,
            calls: Vec::new(),
            stop: None,
            input: Value::Null,
            output: Value::Null,
            usage: None,
        }
    }

    fn alive(&mut self, outs: &mut Vec<Out>) {
        if !self.alive {
            self.alive = true;
            outs.push(Out::Alive);
        }
    }

    fn event(&mut self, event: Event) -> Step {
        match event {
            Event::Line(v) => self.line(&v),
            Event::Relay(why) => Step::Fail(Failure::new(
                502,
                format!("{why}; the turn was stopped and nothing of it was used"),
            )),
            Event::Closed(why) => Step::Fail(Failure::new(502, why)),
        }
    }

    /// Claude Code's sign, every 30 s, that a call this side holds still
    /// runs (kb f236): it names one of the chat's calls as its parent, and
    /// nothing was done. The ones sent while the chat ran the tool are read
    /// in the round that brings its result.
    fn heartbeat(&self, v: &Value) -> bool {
        v["type"] == "tool_progress"
            && v["heartbeat"] == true
            && v["parent_tool_use_id"].as_str().is_some_and(|parent| {
                self.parsed
                    .entries
                    .iter()
                    .any(|e| matches!(&e.mark, Mark::Tool(id, _) if id == parent))
            })
    }

    fn line(&mut self, v: &Value) -> Step {
        if self.heartbeat(v) {
            return Step::Go(Vec::new());
        }
        if !v["parent_tool_use_id"].is_null() {
            return own_work("a task of its own");
        }
        match v["type"].as_str().unwrap_or_default() {
            "system" if v["subtype"] == "init" => init(v, self.parsed),
            "stream_event" => self.stream_event(&v["event"]),
            "result" => self.result(v),
            "control_request" => own_work("a permission"),
            _ => Step::Go(Vec::new()),
        }
    }

    fn stream_event(&mut self, e: &Value) -> Step {
        let mut outs = Vec::new();
        match e["type"].as_str().unwrap_or_default() {
            "message_start" => {
                self.alive(&mut outs);
                self.blocks.clear();
                self.stop = None;
                self.input = e["message"]["usage"].clone();
                self.output = Value::Null;
            }
            "content_block_start" => {
                self.alive(&mut outs);
                let index = e["index"].as_u64().unwrap_or(0);
                let block = &e["content_block"];
                let kind = block["type"].as_str().unwrap_or_default();
                if !ALLOWED_BLOCKS.contains(&kind) {
                    return own_work(kind);
                }
                let read = match kind {
                    "tool_use" => {
                        let sent = block["name"].as_str().unwrap_or_default();
                        let Some(name) = convert::chat_tool(sent).filter(|n| self.parsed.offers(n))
                        else {
                            return Step::Fail(Failure::new(
                                502,
                                format!(
                                    "Claude asked for a tool the chat does not offer ({sent}); \
                                     the turn was stopped and nothing of it was used"
                                ),
                            ));
                        };
                        Block::Tool {
                            id: block["id"].as_str().unwrap_or_default().to_string(),
                            name: name.to_string(),
                            json: String::new(),
                        }
                    }
                    "thinking" | "redacted_thinking" => {
                        if self.thought {
                            outs.push(Out::Reasoning("\n\n".into()));
                        }
                        self.thought = true;
                        Block::Thinking
                    }
                    _ => Block::Text,
                };
                self.blocks.push((index, read));
            }
            "content_block_delta" => {
                let index = e["index"].as_u64().unwrap_or(0);
                let delta = &e["delta"];
                let block = self
                    .blocks
                    .iter_mut()
                    .rev()
                    .find(|(i, _)| *i == index)
                    .map(|(_, b)| b);
                match (delta["type"].as_str().unwrap_or_default(), block) {
                    ("text_delta", Some(Block::Text)) => {
                        if let Some(t) = delta["text"].as_str().filter(|t| !t.is_empty()) {
                            outs.push(Out::Text(t.to_string()));
                        }
                    }
                    ("thinking_delta", Some(Block::Thinking)) => {
                        if let Some(t) = delta["thinking"].as_str().filter(|t| !t.is_empty()) {
                            outs.push(Out::Reasoning(t.to_string()));
                        }
                    }
                    ("input_json_delta", Some(Block::Tool { json, .. })) => {
                        json.push_str(delta["partial_json"].as_str().unwrap_or_default());
                    }
                    _ => {}
                }
            }
            "content_block_stop" => {
                let index = e["index"].as_u64().unwrap_or(0);
                let done = self.blocks.iter().rposition(|(i, _)| *i == index);
                if let Some((_, Block::Tool { id, name, json })) = done.map(|at| &self.blocks[at])
                    && !self.parsed.tools_off
                {
                    let arguments = if json.trim().is_empty() {
                        "{}".to_string()
                    } else {
                        json.clone()
                    };
                    self.calls.push(id.clone());
                    outs.push(Out::Call(Call {
                        id: id.clone(),
                        name: name.clone(),
                        arguments,
                    }));
                }
            }
            "message_delta" => {
                self.stop = e["delta"]["stop_reason"].as_str().map(str::to_string);
                self.output = e["usage"].clone();
            }
            "message_stop" => {
                self.usage = Some(convert::usage(&self.input, &self.output));
                if self.stop.as_deref() == Some("tool_use") && !self.calls.is_empty() {
                    return Step::Calls(std::mem::take(&mut self.calls), self.usage.take());
                }
            }
            _ => {}
        }
        Step::Go(outs)
    }

    fn result(&mut self, v: &Value) -> Step {
        let denied = v["permission_denials"]
            .as_array()
            .is_some_and(|d| !d.is_empty());
        if denied {
            return own_work("a tool it was denied");
        }
        if v["is_error"] == true || v["subtype"] != "success" {
            return Step::Fail(failure_of(v));
        }
        Step::Finished(self.usage.take())
    }
}

/// Claude Code went beyond the chat's tools: the request fails.
fn own_work(what: &str) -> Step {
    Step::Fail(Failure::new(
        502,
        format!(
            "Claude Code began work of its own ({what}); the turn was stopped and nothing of it \
             was used"
        ),
    ))
}

/// The init event: no tool but the relay's, the relay connected, and no
/// API key (a claude.ai sign-in has none).
fn init(v: &Value, parsed: &Parsed) -> Step {
    let key = v["apiKeySource"].as_str().unwrap_or("none");
    if key != "none" {
        return Step::Fail(Failure::new(
            401,
            format!(
                "Claude Code would answer with an API key ({key}), not the profile's claude.ai \
                 sign-in; the turn was stopped"
            ),
        ));
    }
    for tool in v["tools"].as_array().into_iter().flatten() {
        let name = tool.as_str().unwrap_or_default();
        if !convert::chat_tool(name).is_some_and(|n| parsed.offers(n)) {
            return own_work(&format!("its tool {name}"));
        }
    }
    let relay = v["mcp_servers"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|s| s["name"] == SERVER);
    if !parsed.tools.is_empty() && relay.is_none_or(|s| s["status"] != "connected") {
        let status = relay.and_then(|s| s["status"].as_str()).unwrap_or("absent");
        return Step::Fail(Failure::new(
            502,
            format!("the tool relay is {status}; nothing was sent"),
        ));
    }
    Step::Go(Vec::new())
}

/// A turn that ended in an error, as an HTTP status and Claude's words.
fn failure_of(v: &Value) -> Failure {
    let text = match &v["result"] {
        Value::String(s) if !s.is_empty() => s.clone(),
        _ => v["errors"]
            .as_array()
            .map(|e| {
                e.iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join("; ")
            })
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                format!(
                    "the turn failed ({})",
                    v["subtype"].as_str().unwrap_or("error")
                )
            }),
    };
    let lower = text.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| lower.contains(w));
    let status = if has(&["usage limit", "rate limit", "rate_limit", " 429"]) {
        429
    } else if has(&[
        "not logged in",
        "/login",
        "oauth",
        "authentication",
        "invalid api key",
        " 401",
    ]) {
        401
    } else if has(&["prompt is too long", "context window", "too many tokens"]) {
        400
    } else if has(&["overloaded", " 529"]) {
        503
    } else {
        502
    };
    Failure::new(status, format!("Claude: {text}"))
}

/// `GET /v1/models` as the chat reads it (`max_model_len`).
/// The models `/backend`, `/model` and `/effort` offer: [`MODELS`], and
/// any of Claude Code's full model ids.
pub fn catalog() -> Catalog {
    let models = MODELS
        .iter()
        .map(|alias| {
            let mut name = alias.to_string();
            name[..1].make_ascii_uppercase();
            Model {
                slug: (*alias).to_string(),
                description: format!("the newest {name}, as Claude Code picks it"),
                name: format!("Claude {name}"),
                efforts: EFFORTS.iter().map(|e| (*e).to_string()).collect(),
                default_effort: Some(DEFAULT_EFFORT.into()),
                context_window: Some(WINDOW),
                listed: true,
                images: true,
                max_output: None,
            }
        })
        .collect();
    Catalog {
        models,
        ids_with_prefix: Some("claude-".into()),
        id_windows: OLDER_WINDOWS
            .iter()
            .map(|(start, window)| ((*start).to_string(), *window))
            .collect(),
    }
}

/// A model Claude Code is asked for: one of [`catalog`]'s, nothing it
/// would read as a flag.
fn known_model(model: &str) -> bool {
    catalog().get(model).is_some()
}

fn models_list() -> Value {
    let data: Vec<Value> = MODELS
        .iter()
        .map(|m| json!({"id": m, "object": "model", "owned_by": "anthropic", "max_model_len": WINDOW}))
        .collect();
    json!({"object": "list", "data": data})
}

/// Claude Code itself, in the profile's home.
struct ClaudeCode {
    home: Home,
    run: Run,
}

fn not_started(home: &Home, e: &std::io::Error) -> Failure {
    Failure::new(
        0,
        format!(
            "could not start {} ({e}); install Claude Code or set CLAUDE_BIN",
            home.bin.display()
        ),
    )
}

impl Launch for ClaudeCode {
    fn signed_in(&self) -> BoxFuture<'_, Result<Option<SignedIn>, Failure>> {
        Box::pin(async move { signed_in_with(&self.home, &self.run).await })
    }

    fn start(&self, args: Vec<String>, cwd: &Path) -> Result<Pipes, Failure> {
        let mut child = self
            .home
            .command(cwd)
            .args(args)
            .spawn()
            .map_err(|e| not_started(&self.home, &e))?;
        let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            return Err(Failure::new(0, "Claude Code started without its pipes"));
        };
        let stderr = child
            .stderr
            .take()
            .map(|e| Box::new(e) as Box<dyn tokio::io::AsyncRead + Unpin + Send>);
        Ok(Pipes {
            stdin: Box::new(stdin),
            stdout: Box::new(stdout),
            stderr,
            child: Some(child),
        })
    }
}

async fn signed_in_with(home: &Home, run: &Run) -> Result<Option<SignedIn>, Failure> {
    let local = |e: std::io::Error| Failure::new(0, format!("{}: {e}", run.dir.display()));
    home.prepare()
        .map_err(|e| Failure::new(0, format!("{}: {e}", home.dir.display())))?;
    run.prepare().map_err(local)?;
    let output = home
        .status(&run.work_dir())
        .output()
        .await
        .map_err(|e| not_started(home, &e))?;
    let status = serde_json::from_slice::<Value>(&output.stdout).unwrap_or(Value::Null);
    Ok(SignedIn::from_status(&status))
}

/// Who `home` is signed in to Claude as, asked of `claude auth status`
/// run as the route runs it, in `run`; `None` when it is not signed in
/// with a claude.ai subscription.
pub async fn signed_in(home: &Home, run: &Run) -> Result<Option<SignedIn>, String> {
    signed_in_with(home, run).await.map_err(|f| f.message)
}

#[cfg(test)]
#[path = "client_tests.rs"]
mod tests;
