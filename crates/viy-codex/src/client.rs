//! [`Subscription`]: Chat Completions requests answered by Codex threads.
//!
//! A request is placed on a thread ([`Inner::begin`]): one whose history
//! the request's extends, else a new one. An idle thread takes the new
//! messages (the last user message as the turn's input, any before it
//! injected); a thread whose model waits for tool results gets them as the
//! answers to its `item/tool/call` requests, and its turn goes on. The
//! reply is read from the thread's events until the turn ends, or until a
//! tool call has come and nothing else follows for a moment
//! ([`QUIET`]): then the round ends with `finish_reason: "tool_calls"`, the
//! calls go to the chat to run, and the thread waits in the pool for their
//! results. A call that comes after that moment waits in the thread's
//! queue and is the next round's.
//!
//! Codex emits a turn's token counts only once its tool calls are answered
//! (codex-rs `core/src/session/turn.rs`, "Emit token counts only after
//! pending tools resolve"), so they cannot mark a round's end, and a tool
//! round carries no usage; the round that ends the turn does.

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::PoisonError;
use std::time::Duration;
use std::time::Instant;
use std::time::SystemTime;

use serde_json::Value;
use serde_json::json;
use tokio::sync::Semaphore;
use tokio::sync::mpsc;
use viy_http::Body;
use viy_http::BoxFuture;
use viy_http::HttpClient;
use viy_http::HttpError;
use viy_http::Method;
use viy_http::Request;
use viy_http::Response;

use crate::catalog;
use crate::catalog::Catalog;
use crate::convert;
use crate::convert::Mark;
use crate::convert::Parsed;
use crate::home;
use crate::home::Home;
use crate::rpc;
use crate::rpc::Incoming;
use crate::rpc::Rpc;
use crate::rpc::RpcError;

/// How long a round waits after a tool call for more of the same reply.
const QUIET: Duration = Duration::from_millis(300);

/// Threads kept for later requests; the least recently used goes first.
const MAX_THREADS: usize = 6;

/// A reply that sends nothing this long gets an SSE comment, so the
/// chat's read timeout measures silence of the app-server, not thinking.
const KEEPALIVE: Duration = Duration::from_secs(30);

/// The catalog is fetched again when older than this.
const CATALOG_AGE: Duration = Duration::from_secs(24 * 3600);

/// What a call gets on a request that offers no tools (`tool_choice:
/// "none"`): the model asked anyway.
const TOOLS_OFF: &str = "Tools cannot be called for this reply. Answer from what you already have.";

/// The items a thread may hold. Anything else is Codex acting on its own:
/// the turn is stopped and the request fails (kb d204).
const ALLOWED_ITEMS: &[&str] = &[
    "userMessage",
    "agentMessage",
    "reasoning",
    "dynamicToolCall",
    "contextCompaction",
];

/// Why a request got no reply: an HTTP status and what to show, or, with
/// status 0, no connection at all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Failure {
    pub status: u16,
    pub message: String,
}

impl Failure {
    fn new(status: u16, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }

    fn not_signed_in() -> Self {
        Self::new(401, NOT_SIGNED_IN)
    }

    fn response(self) -> Result<Response, HttpError> {
        if self.status == 0 {
            return Err(HttpError::Connect(self.message));
        }
        Ok(Response::new(
            self.status,
            Fixed(Some(self.message.into_bytes())),
        ))
    }
}

impl From<RpcError> for Failure {
    fn from(e: RpcError) -> Self {
        match e {
            RpcError::Server { message, .. } => Self::new(502, format!("Codex: {message}")),
            RpcError::Closed(why) => Self::new(502, why),
        }
    }
}

/// Starts the app-server and knows the catalog: Codex itself, or a test's
/// fake.
pub(crate) trait Launch: Send + Sync + 'static {
    fn catalog(&self) -> BoxFuture<'_, Result<Catalog, Failure>>;
    /// A connection to a new app-server started with the catalog.
    fn connect(&self) -> BoxFuture<'_, Result<Rpc, Failure>>;
}

/// What a home that is not signed in says, before how to sign in.
const NOT_SIGNED_IN: &str = "Not signed in to ChatGPT.";

/// The chat on a ChatGPT subscription, as an [`HttpClient`] (module docs).
#[derive(Clone)]
pub struct Subscription {
    inner: Arc<Inner>,
}

impl Subscription {
    /// The subscription signed in to in `home`, through its `codex`.
    pub fn new(home: Home) -> Self {
        Self::with_launch(Box::new(Codex { home }), QUIET)
    }

    /// The subscription of the account `name`, signed in to in `home`
    /// (kb d205): a sign-in that ended says to sign in to `name` again.
    pub fn for_account(home: Home, name: &str) -> Self {
        let mut sub = Self::new(home);
        if let Some(inner) = Arc::get_mut(&mut sub.inner) {
            inner.sign_in = format!("viy profile login {name}");
        }
        sub
    }

    pub(crate) fn with_launch(launch: Box<dyn Launch>, quiet: Duration) -> Self {
        Self {
            inner: Arc::new(Inner {
                launch,
                quiet,
                sign_in: "viy login".into(),
                gate: Semaphore::new(1),
                rpc: Mutex::default(),
                catalog: Mutex::default(),
                pool: Mutex::default(),
            }),
        }
    }

    /// The models the subscription offers, fetched once per chat (and
    /// again when a day old).
    pub async fn models(&self) -> Result<Catalog, String> {
        self.inner.catalog().await.map_err(|f| f.message)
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
    quiet: Duration,
    /// The command that signs this account in again.
    sign_in: String,
    /// One start at a time.
    gate: Semaphore,
    rpc: Mutex<Option<Arc<Rpc>>>,
    catalog: Mutex<Option<Catalog>>,
    pool: Mutex<Vec<Live>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Inner {
    async fn handle(self: Arc<Self>, request: Request) -> Result<Response, HttpError> {
        let path = request.url.split('?').next().unwrap_or_default();
        if request.method == Method::GET && path.ends_with("/v1/models") {
            return match self.catalog().await {
                Ok(catalog) => json_response(&models_list(&catalog)),
                Err(f) => f.response(),
            };
        }
        if request.method == Method::POST && path.ends_with("/v1/chat/completions") {
            let body = request.body.unwrap_or_default();
            return self.chat(&body).await;
        }
        Failure::new(404, format!("{path}: not found on the ChatGPT route")).response()
    }

    /// A sign-in that ended, with the command that signs in again.
    fn said(&self, f: Failure) -> Failure {
        if f.status == 401 && f.message == NOT_SIGNED_IN {
            Failure::new(
                401,
                format!("{NOT_SIGNED_IN} Sign in with: {}", self.sign_in),
            )
        } else {
            f
        }
    }

    async fn catalog(&self) -> Result<Catalog, Failure> {
        if let Some(catalog) = lock(&self.catalog).clone() {
            return Ok(catalog);
        }
        let catalog = self.launch.catalog().await.map_err(|f| self.said(f))?;
        *lock(&self.catalog) = Some(catalog.clone());
        Ok(catalog)
    }

    /// The app-server, started and signed in to, once.
    async fn connection(&self) -> Result<Arc<Rpc>, Failure> {
        let current = || lock(&self.rpc).clone().filter(|r| r.closed().is_none());
        if let Some(rpc) = current() {
            return Ok(rpc);
        }
        let _one = self
            .gate
            .acquire()
            .await
            .map_err(|_| Failure::new(0, "the ChatGPT route is closing"))?;
        if let Some(rpc) = current() {
            return Ok(rpc);
        }
        self.catalog().await?;
        let rpc = Arc::new(self.launch.connect().await?);
        handshake(&rpc).await.map_err(|f| self.said(f))?;
        *lock(&self.rpc) = Some(Arc::clone(&rpc));
        // Threads of a server that stopped are gone with it.
        lock(&self.pool).retain(|live| Arc::ptr_eq(&live.rpc, &rpc));
        Ok(rpc)
    }

    async fn chat(self: Arc<Self>, body: &[u8]) -> Result<Response, HttpError> {
        let parsed = match serde_json::from_slice::<Value>(body)
            .map_err(|e| e.to_string())
            .and_then(|b| convert::parse(&b))
        {
            Ok(parsed) => parsed,
            Err(e) => return Failure::new(400, e).response(),
        };
        let rpc = match self.connection().await {
            Ok(rpc) => rpc,
            Err(f) => return f.response(),
        };
        let live = match self.begin(&rpc, &parsed).await {
            Ok(live) => live,
            Err(f) => return f.response(),
        };
        let stream = parsed.stream;
        let (tx, mut rx) = mpsc::channel(256);
        tokio::spawn(Arc::clone(&self).drive(live, parsed, tx));
        if stream {
            return match rx.recv().await {
                None => Failure::new(502, "the reply ended before it began").response(),
                Some(Out::Fail(f)) => f.response(),
                Some(first) => Ok(Response::new(
                    200,
                    Sse {
                        first: Some(first),
                        rx,
                        calls: 0,
                        done: false,
                    },
                )
                .with_headers([("content-type", "text/event-stream")])),
            };
        }
        let mut reply = Whole::default();
        while let Some(out) = rx.recv().await {
            match out {
                Out::Alive => {}
                Out::Text(t) => reply.text.push_str(&t),
                Out::Reasoning(t) => reply.reasoning.push_str(&t),
                Out::Call(call) => reply.calls.push(call),
                Out::Done { finish, usage } => {
                    return json_response(&reply.body(finish, usage));
                }
                Out::Fail(f) => return f.response(),
            }
        }
        Failure::new(502, "the reply ended before it was complete").response()
    }

    /// Puts the request on a thread and sets it going.
    async fn begin(&self, rpc: &Arc<Rpc>, parsed: &Parsed) -> Result<Live, Failure> {
        let (mut live, held) = match self.take(rpc, parsed) {
            Some(live) => {
                let held = live.marks.len();
                (live, held)
            }
            None => (self.start_thread(rpc, parsed).await?, 0),
        };
        let rest = &parsed.entries[held..];
        if live.waiting.is_empty() {
            let (inject, input) = match rest.split_last() {
                Some((last, before)) if last.input.is_some() => {
                    (before, last.input.clone().unwrap_or_default())
                }
                _ => (rest, Vec::new()),
            };
            let items: Vec<Value> = inject.iter().flat_map(|e| e.items.clone()).collect();
            if !items.is_empty() {
                rpc.request(
                    "thread/inject_items",
                    json!({"threadId": live.id, "items": items}),
                )
                .await?;
            }
            let effort = self.effort(parsed);
            let mut params = json!({
                "threadId": live.id,
                "input": input,
                "effort": effort,
                "summary": "auto",
            });
            if !parsed.model.is_empty() {
                params["model"] = json!(parsed.model);
            }
            let started = rpc.request("turn/start", params).await?;
            live.turn = started["turn"]["id"].as_str().map(str::to_string);
        } else {
            for (id, call) in std::mem::take(&mut live.waiting) {
                let answer = rest
                    .iter()
                    .find(|e| matches!(&e.mark, Mark::Tool(c, _) if *c == call))
                    .and_then(|e| e.output.clone())
                    .unwrap_or_else(|| json!({"contentItems": [], "success": false}));
                rpc.respond(&id, answer);
            }
        }
        live.marks = parsed.marks().cloned().collect();
        Ok(live)
    }

    /// The effort the request asks for, when its model takes it; else the
    /// model's own.
    fn effort(&self, parsed: &Parsed) -> Option<String> {
        let wanted = parsed.effort.as_deref()?;
        match lock(&self.catalog)
            .as_ref()
            .and_then(|c| c.get(&parsed.model))
        {
            Some(model) => model.effort_for(wanted),
            None => Some(wanted.to_string()),
        }
    }

    async fn start_thread(&self, rpc: &Arc<Rpc>, parsed: &Parsed) -> Result<Live, Failure> {
        let mut params = json!({
            "approvalPolicy": "never",
            "sandbox": "read-only",
            "baseInstructions": parsed.instructions,
            "ephemeral": true,
            "dynamicTools": parsed.tools,
            "environments": [],
            "allowProviderModelFallback": false,
        });
        if !parsed.model.is_empty() {
            params["model"] = json!(parsed.model);
        }
        let started = rpc.request("thread/start", params).await?;
        let id = started["thread"]["id"]
            .as_str()
            .ok_or_else(|| Failure::new(502, "Codex started a thread without an id"))?
            .to_string();
        Ok(Live {
            rx: rpc.subscribe(&id),
            rpc: Arc::clone(rpc),
            id,
            key: parsed.key,
            marks: Vec::new(),
            turn: None,
            waiting: Vec::new(),
            used: Instant::now(),
        })
    }

    /// The pooled thread that takes `parsed`, holding the most of it.
    fn take(&self, rpc: &Arc<Rpc>, parsed: &Parsed) -> Option<Live> {
        let mut pool = lock(&self.pool);
        let best = pool
            .iter()
            .enumerate()
            .filter(|(_, live)| Arc::ptr_eq(&live.rpc, rpc) && live.takes(parsed))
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
            while pool.len() > MAX_THREADS {
                // An idle thread first, then the one used longest ago.
                let Some(i) = pool
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, l)| (l.turn.is_some(), l.used))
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

    /// Reads the thread's events into `out` until the round ends.
    async fn drive(self: Arc<Self>, mut live: Live, parsed: Parsed, out: mpsc::Sender<Out>) {
        let mut round = Round::new(&parsed);
        loop {
            let wake = {
                let quiet = !round.calls.is_empty();
                let recv = live.rx.recv();
                let wait = async {
                    if quiet {
                        tokio::time::timeout(self.quiet, recv)
                            .await
                            .map_or(Wake::Quiet, Wake::Event)
                    } else {
                        Wake::Event(recv.await)
                    }
                };
                tokio::select! {
                    wake = wait => wake,
                    () = out.closed() => Wake::Gone,
                }
            };
            let step = match wake {
                // The chat stopped reading (Ctrl-C): the thread goes, its
                // turn interrupted.
                Wake::Gone => return,
                Wake::Quiet => {
                    live.marks
                        .push(Mark::Assistant(std::mem::take(&mut round.calls)));
                    if out
                        .send(Out::Done {
                            finish: "tool_calls",
                            usage: None,
                        })
                        .await
                        .is_ok()
                    {
                        self.put(live);
                    }
                    return;
                }
                Wake::Event(None) => Step::Fail(
                    Failure::new(
                        502,
                        live.rpc
                            .closed()
                            .unwrap_or_else(|| "the Codex app-server stopped".into()),
                    ),
                    false,
                ),
                Wake::Event(Some(Incoming::Notification { method, params })) => {
                    round.notification(&method, &params)
                }
                Wake::Event(Some(Incoming::Request { id, method, params })) => {
                    round.request(&mut live, &id, &method, &params)
                }
            };
            match step {
                Step::Go(outs) => {
                    for o in outs {
                        if out.send(o).await.is_err() {
                            return;
                        }
                    }
                }
                Step::Finished(usage) => {
                    live.turn = None;
                    live.marks.push(Mark::Assistant(Vec::new()));
                    if out
                        .send(Out::Done {
                            finish: "stop",
                            usage,
                        })
                        .await
                        .is_ok()
                    {
                        self.put(live);
                    }
                    return;
                }
                Step::Fail(failure, stop) => {
                    if !stop {
                        live.turn = None;
                    }
                    let _ = out.send(Out::Fail(failure)).await;
                    return;
                }
            }
        }
    }
}

/// A thread the chat continues.
struct Live {
    rpc: Arc<Rpc>,
    id: String,
    rx: mpsc::UnboundedReceiver<Incoming>,
    /// The instructions and tools it was started with.
    key: u64,
    /// The chat's messages it holds.
    marks: Vec<Mark>,
    /// The turn under way.
    turn: Option<String>,
    /// Tool calls handed to the chat, not yet answered: the request id and
    /// the call id.
    waiting: Vec<(Value, String)>,
    used: Instant,
}

impl Live {
    /// Whether `parsed` continues this thread: the same instructions and
    /// tools, its history and then something new; for a thread waiting on
    /// tool calls, exactly their results.
    fn takes(&self, parsed: &Parsed) -> bool {
        let held = self.marks.len();
        if self.key != parsed.key
            || parsed.entries.len() <= held
            || self.marks.iter().zip(parsed.marks()).any(|(a, b)| a != b)
        {
            return false;
        }
        let rest = &parsed.entries[held..];
        if self.waiting.is_empty() {
            return self.turn.is_none();
        }
        let answered: HashSet<&str> = rest
            .iter()
            .filter_map(|e| match &e.mark {
                Mark::Tool(id, _) => Some(id.as_str()),
                _ => None,
            })
            .collect();
        rest.len() == self.waiting.len()
            && answered.len() == rest.len()
            && self
                .waiting
                .iter()
                .all(|(_, c)| answered.contains(c.as_str()))
    }
}

impl Drop for Live {
    /// A thread nobody continues: its turn is interrupted and Codex lets
    /// it go.
    fn drop(&mut self) {
        self.rpc.unsubscribe(&self.id);
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let rpc = Arc::clone(&self.rpc);
        let id = self.id.clone();
        let turn = self.turn.take();
        runtime.spawn(async move {
            if let Some(turn) = turn {
                let _ = rpc
                    .request("turn/interrupt", json!({"threadId": id, "turnId": turn}))
                    .await;
            }
            let _ = rpc
                .request("thread/unsubscribe", json!({"threadId": id}))
                .await;
        });
    }
}

enum Wake {
    Event(Option<Incoming>),
    Quiet,
    Gone,
}

/// What one event does to the reply.
enum Step {
    Go(Vec<Out>),
    /// The turn ended; its last request's usage.
    Finished(Option<Value>),
    /// The request fails; `true`: the turn is still running and is stopped.
    Fail(Failure, bool),
}

/// The reply as it is read.
#[derive(Debug, Clone, PartialEq)]
enum Out {
    /// The model has begun.
    Alive,
    Text(String),
    Reasoning(String),
    Call(Call),
    Done {
        finish: &'static str,
        usage: Option<Value>,
    },
    Fail(Failure),
}

#[derive(Debug, Clone, PartialEq)]
struct Call {
    id: String,
    name: String,
    arguments: String,
}

/// One round's state.
struct Round<'a> {
    parsed: &'a Parsed,
    calls: Vec<String>,
    alive: bool,
    /// Messages whose text came in deltas.
    streamed: HashSet<String>,
    /// The reasoning summary part last read, to set the next apart.
    part: Option<(String, i64)>,
    usage: Option<Value>,
    error: Option<Failure>,
}

impl<'a> Round<'a> {
    fn new(parsed: &'a Parsed) -> Self {
        Self {
            parsed,
            calls: Vec::new(),
            alive: false,
            streamed: HashSet::new(),
            part: None,
            usage: None,
            error: None,
        }
    }

    fn alive(&mut self, outs: &mut Vec<Out>) {
        if !self.alive {
            self.alive = true;
            outs.push(Out::Alive);
        }
    }

    fn notification(&mut self, method: &str, params: &Value) -> Step {
        let mut outs = Vec::new();
        match method {
            "item/started" | "item/completed" => {
                let item = &params["item"];
                let kind = item["type"].as_str().unwrap_or_default();
                if !ALLOWED_ITEMS.contains(&kind) {
                    return Step::Fail(
                        Failure::new(
                            502,
                            format!(
                                "Codex began work of its own ({kind}); the turn was stopped and \
                                 nothing of it was used"
                            ),
                        ),
                        true,
                    );
                }
                self.alive(&mut outs);
                if method == "item/completed" && kind == "agentMessage" {
                    let id = item["id"].as_str().unwrap_or_default();
                    let text = item["text"].as_str().unwrap_or_default();
                    if !self.streamed.contains(id) && !text.is_empty() {
                        outs.push(Out::Text(text.to_string()));
                    }
                }
            }
            "item/agentMessage/delta" => {
                self.alive(&mut outs);
                if let Some(id) = params["itemId"].as_str() {
                    self.streamed.insert(id.to_string());
                }
                if let Some(delta) = params["delta"].as_str().filter(|d| !d.is_empty()) {
                    outs.push(Out::Text(delta.to_string()));
                }
            }
            "item/reasoning/summaryTextDelta" | "item/reasoning/textDelta" => {
                self.alive(&mut outs);
                let at = (
                    params["itemId"].as_str().unwrap_or_default().to_string(),
                    params["summaryIndex"]
                        .as_i64()
                        .or(params["contentIndex"].as_i64())
                        .unwrap_or(0),
                );
                let mut text = String::new();
                if self.part.as_ref().is_some_and(|p| *p != at) {
                    text.push_str("\n\n");
                }
                self.part = Some(at);
                text.push_str(params["delta"].as_str().unwrap_or_default());
                if !text.is_empty() {
                    outs.push(Out::Reasoning(text));
                }
            }
            "thread/tokenUsage/updated" => {
                let last = &params["tokenUsage"]["last"];
                if last.is_object() {
                    self.usage = Some(convert::usage(last));
                }
            }
            "error" => {
                if params["willRetry"] != true {
                    self.error = Some(failure_of(&params["error"]));
                }
            }
            "turn/completed" => {
                let turn = &params["turn"];
                return match turn["status"].as_str() {
                    Some("completed") => Step::Finished(self.usage.take()),
                    Some("interrupted") => {
                        Step::Fail(Failure::new(502, "Codex interrupted the turn"), false)
                    }
                    _ => {
                        let failure = if turn["error"].is_object() {
                            failure_of(&turn["error"])
                        } else {
                            self.error
                                .take()
                                .unwrap_or_else(|| Failure::new(502, "the turn failed"))
                        };
                        Step::Fail(failure, false)
                    }
                };
            }
            _ => {}
        }
        Step::Go(outs)
    }

    fn request(&mut self, live: &mut Live, id: &Value, method: &str, params: &Value) -> Step {
        let tool = params["tool"].as_str().unwrap_or_default();
        if method != "item/tool/call"
            || !params["namespace"].is_null()
            || !self.parsed.calls_tool(tool)
        {
            live.rpc.refuse(id, "not allowed by this client");
            let what = if method == "item/tool/call" {
                format!("a tool the chat does not offer ({tool})")
            } else {
                method.to_string()
            };
            return Step::Fail(
                Failure::new(
                    502,
                    format!(
                        "Codex asked for {what}; the turn was stopped and nothing of it was used"
                    ),
                ),
                true,
            );
        }
        if self.parsed.tools_off {
            live.rpc.respond(
                id,
                json!({"contentItems": [{"type": "inputText", "text": TOOLS_OFF}], "success": false}),
            );
            return Step::Go(Vec::new());
        }
        let call_id = params["callId"].as_str().unwrap_or_default().to_string();
        let arguments = match &params["arguments"] {
            Value::String(s) => s.clone(),
            Value::Null => "{}".to_string(),
            other => other.to_string(),
        };
        live.waiting.push((id.clone(), call_id.clone()));
        self.calls.push(call_id.clone());
        let mut outs = Vec::new();
        self.alive(&mut outs);
        outs.push(Out::Call(Call {
            id: call_id,
            name: tool.to_string(),
            arguments,
        }));
        Step::Go(outs)
    }
}

/// Codex's `TurnError` as an HTTP status and a message.
fn failure_of(error: &Value) -> Failure {
    let mut message = error["message"]
        .as_str()
        .unwrap_or("the turn failed")
        .to_string();
    if let Some(more) = error["additionalDetails"]
        .as_str()
        .filter(|s| !s.is_empty())
    {
        message = format!("{message} ({more})");
    }
    let info = &error["codexErrorInfo"];
    let status = match info.as_str() {
        Some("unauthorized") => 401,
        Some("usageLimitExceeded" | "rateLimitExceeded") => 429,
        Some("contextWindowExceeded" | "badRequest") => 400,
        Some("modelNotFound") => 404,
        Some("serverOverloaded") => 503,
        Some("internalServerError") => 500,
        _ => ["httpConnectionFailed", "responseStreamConnectionFailed"]
            .iter()
            .find_map(|k| info[k]["httpStatusCode"].as_u64())
            .and_then(|s| u16::try_from(s).ok())
            .filter(|s| *s >= 400)
            .unwrap_or(502),
    };
    Failure::new(status, format!("ChatGPT: {message}"))
}

/// Starts the app-server and checks it is signed in to ChatGPT.
async fn handshake(rpc: &Rpc) -> Result<(), Failure> {
    match account(rpc).await? {
        Some(_) => Ok(()),
        None => Err(Failure::not_signed_in()),
    }
}

/// Who a Codex home is signed in to ChatGPT as (kb d205).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedIn {
    pub email: Option<String>,
    /// ChatGPT's plan: `plus`, `pro`.
    pub plan: Option<String>,
}

impl SignedIn {
    /// From `account/read`'s answer; `None` unless it is a ChatGPT sign-in.
    pub(crate) fn from_account(answer: &Value) -> Option<Self> {
        let account = &answer["account"];
        if account["type"] != "chatgpt" {
            return None;
        }
        let text = |v: &Value| v.as_str().filter(|s| !s.is_empty()).map(str::to_string);
        Some(Self {
            email: text(&account["email"]),
            plan: text(&account["planType"]).filter(|p| p != "unknown"),
        })
    }
}

/// Initializes the app-server and reads its account.
async fn account(rpc: &Rpc) -> Result<Option<SignedIn>, Failure> {
    rpc.request(
        "initialize",
        json!({
            "clientInfo": {"name": home::CLIENT_NAME, "title": null, "version": "1.0.0"},
            "capabilities": {"experimentalApi": true},
        }),
    )
    .await?;
    rpc.notify("initialized", json!({}));
    let answer = rpc
        .request("account/read", json!({"refreshToken": false}))
        .await?;
    Ok(SignedIn::from_account(&answer))
}

/// Who `home` is signed in to ChatGPT as, asked of a plain app-server
/// there; `None` when it is not signed in.
pub async fn signed_in(home: &Home) -> Result<Option<SignedIn>, String> {
    home.prepare()
        .map_err(|e| format!("{}: {e}", home.dir.display()))?;
    let codex = Codex { home: home.clone() };
    let rpc = codex.spawn(None).map_err(|f| f.message)?;
    account(&rpc).await.map_err(|f| f.message)
}

/// Codex itself, in the chat's Codex home.
struct Codex {
    home: Home,
}

impl Codex {
    fn spawn(&self, catalog: Option<&std::path::Path>) -> Result<Rpc, Failure> {
        rpc::spawn(self.home.app_server(catalog)).map_err(|e| {
            Failure::new(
                0,
                format!(
                    "could not start {} ({e}); install Codex or set CODEX_BIN",
                    self.home.bin.display()
                ),
            )
        })
    }

    /// Asks a plain app-server for the model list, which Codex keeps in
    /// `models_cache.json`, and writes the catalog from it.
    async fn refresh(&self) -> Result<Catalog, Failure> {
        let rpc = self.spawn(None)?;
        handshake(&rpc).await?;
        let listed = rpc.request("model/list", json!({})).await;
        drop(rpc);
        let cache = std::fs::read(self.home.models_cache())
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok());
        let Some(stripped) = cache.as_ref().and_then(catalog::stripped) else {
            let why = listed
                .err()
                .map_or_else(|| "no model list".into(), |e| e.to_string());
            return Err(Failure::new(
                502,
                format!("Codex could not fetch ChatGPT's models: {why}"),
            ));
        };
        let path = self.home.catalog_file();
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, stripped.to_string())
            .and_then(|()| std::fs::rename(&tmp, &path))
            .map_err(|e| Failure::new(0, format!("{}: {e}", path.display())))?;
        Catalog::parse(&stripped).ok_or_else(|| Failure::new(502, "ChatGPT offers no model"))
    }
}

impl Launch for Codex {
    fn catalog(&self) -> BoxFuture<'_, Result<Catalog, Failure>> {
        Box::pin(async move {
            self.home
                .prepare()
                .map_err(|e| Failure::new(0, format!("{}: {e}", self.home.dir.display())))?;
            let path = self.home.catalog_file();
            let fresh = std::fs::metadata(&path)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| SystemTime::now().duration_since(t).ok())
                .is_some_and(|age| age < CATALOG_AGE);
            if fresh
                && let Some(catalog) = std::fs::read(&path)
                    .ok()
                    .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
                    .and_then(|v| Catalog::parse(&v))
            {
                return Ok(catalog);
            }
            self.refresh().await
        })
    }

    fn connect(&self) -> BoxFuture<'_, Result<Rpc, Failure>> {
        Box::pin(async move { self.spawn(Some(&self.home.catalog_file())) })
    }
}

/// `GET /v1/models` as the chat reads it (`max_model_len`).
fn models_list(catalog: &Catalog) -> Value {
    let data: Vec<Value> = catalog
        .models
        .iter()
        .map(|m| {
            let mut row = json!({"id": m.slug, "object": "model", "owned_by": "openai"});
            if let Some(window) = m.context_window {
                row["max_model_len"] = json!(window);
            }
            row
        })
        .collect();
    json!({"object": "list", "data": data})
}

fn json_response(body: &Value) -> Result<Response, HttpError> {
    Ok(
        Response::new(200, Fixed(Some(body.to_string().into_bytes())))
            .with_headers([("content-type", "application/json")]),
    )
}

/// A body in one piece.
struct Fixed(Option<Vec<u8>>);

impl Body for Fixed {
    fn chunk(&mut self) -> BoxFuture<'_, Result<Option<Vec<u8>>, HttpError>> {
        let chunk = self.0.take();
        Box::pin(async move { Ok(chunk) })
    }
}

/// A streamed reply as Chat Completions SSE.
struct Sse {
    first: Option<Out>,
    rx: mpsc::Receiver<Out>,
    calls: usize,
    done: bool,
}

fn data(chunk: &Value) -> Vec<u8> {
    format!("data: {chunk}\n\n").into_bytes()
}

impl Body for Sse {
    fn chunk(&mut self) -> BoxFuture<'_, Result<Option<Vec<u8>>, HttpError>> {
        Box::pin(async move {
            loop {
                if self.done {
                    return Ok(None);
                }
                let out = match self.first.take() {
                    Some(out) => out,
                    None => match tokio::time::timeout(KEEPALIVE, self.rx.recv()).await {
                        Err(_) => return Ok(Some(b": keepalive\n\n".to_vec())),
                        Ok(Some(out)) => out,
                        Ok(None) => {
                            self.done = true;
                            return Err(HttpError::Network(
                                "the Codex app-server stopped mid-reply".into(),
                            ));
                        }
                    },
                };
                match out {
                    Out::Alive => {}
                    Out::Text(t) => {
                        return Ok(Some(data(&convert::delta_chunk(json!({"content": t})))));
                    }
                    Out::Reasoning(t) => {
                        return Ok(Some(data(&convert::delta_chunk(
                            json!({"reasoning_content": t}),
                        ))));
                    }
                    Out::Call(call) => {
                        let index = self.calls;
                        self.calls += 1;
                        return Ok(Some(data(&convert::delta_chunk(json!({
                            "tool_calls": [{
                                "index": index,
                                "id": call.id,
                                "type": "function",
                                "function": {"name": call.name, "arguments": call.arguments},
                            }],
                        })))));
                    }
                    Out::Done { finish, usage } => {
                        self.done = true;
                        let mut bytes = data(&convert::finish_chunk(finish));
                        if let Some(usage) = usage {
                            bytes.extend(data(&json!({
                                "object": "chat.completion.chunk",
                                "choices": [],
                                "usage": usage,
                            })));
                        }
                        bytes.extend(b"data: [DONE]\n\n");
                        return Ok(Some(bytes));
                    }
                    Out::Fail(f) => {
                        self.done = true;
                        return Err(HttpError::Network(f.message));
                    }
                }
            }
        })
    }
}

/// A reply read whole, for a request that is not streamed.
#[derive(Default)]
struct Whole {
    text: String,
    reasoning: String,
    calls: Vec<Call>,
}

impl Whole {
    fn body(&self, finish: &str, usage: Option<Value>) -> Value {
        let mut message = json!({"role": "assistant", "content": self.text});
        if !self.reasoning.is_empty() {
            message["reasoning_content"] = json!(self.reasoning);
        }
        if !self.calls.is_empty() {
            message["tool_calls"] = self
                .calls
                .iter()
                .map(|c| {
                    json!({
                        "id": c.id,
                        "type": "function",
                        "function": {"name": c.name, "arguments": c.arguments},
                    })
                })
                .collect();
        }
        let mut body = json!({
            "object": "chat.completion",
            "choices": [{"index": 0, "message": message, "finish_reason": finish}],
        });
        if let Some(usage) = usage {
            body["usage"] = usage;
        }
        body
    }
}

#[cfg(test)]
#[path = "client_tests.rs"]
mod tests;
