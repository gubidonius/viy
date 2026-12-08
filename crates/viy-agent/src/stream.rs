//! One request to the model and its streamed reply: rpctl's `_stream_once`
//! and `_consume` (chat.py 1098-1256). The SSE body is read line by line as
//! rp's `iter_lines` does: `data: ` lines only, `[DONE]` ends it, a line
//! that is not JSON is skipped. Reasoning comes as `reasoning` (vLLM 0.27, 0.33)
//! or `reasoning_content` (older builds, other servers); tool calls are
//! reassembled by index; the last usage and finish reason are kept. Every
//! chunk touches the pod's activity file through the caller's `touch`, as
//! rp's `idle.touch()`: a streaming chat keeps the pod from being reaped.
//!
//! A failed request says why in notices (rp's red and dim lines) and gives
//! `None`, as rp's `_stream_once` does. On a subscription route, a 429
//! that says when to come back (Retry-After) is waited out and sent again,
//! a few times, as Codex retries a rate limit (kb d212); the pod's
//! requests are rp's and are not.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use viy_http::HttpClient;
use viy_http::HttpError;
use viy_http::Method;
use viy_http::Request;
use viy_http::user_agent;
use viy_protocol::DeltaEvent;
use viy_protocol::EventMsg;
use viy_protocol::NoticeEvent;
use viy_protocol::NoticeLevel;
use viy_protocol::TokenCountEvent;

/// Where the model is: the backend's base URL, key and kind, as
/// `viy_pod::backend::Backend` gives them (viy-agent sits below viy-pod).
#[derive(Clone)]
pub struct Endpoint {
    /// Without a trailing `/`.
    pub base: String,
    pub key: String,
    /// The backend's name: `runpod`, `openai` or `local`, or a
    /// subscription's, `chatgpt` (kb d204) or `claude` (kb d206).
    pub backend: String,
    pub is_vllm: bool,
    pub http: Arc<dyn HttpClient>,
}

impl Endpoint {
    /// A request to `path` with rp's headers.
    pub fn request(&self, method: Method, path: &str) -> Request {
        Request::new(method, format!("{}{path}", self.base))
            .header("User-Agent", user_agent::RP_REQUESTS)
            .header("Accept", "*/*")
            .header("Authorization", format!("Bearer {}", self.key))
    }

    /// Whether the turns go to a subscription, whose route says in its
    /// own words what went wrong and what to do.
    fn is_subscription(&self) -> bool {
        viy_config::accounts::Backend::parse(&self.backend).is_some()
    }

    /// Whether the base URL is the local end of the SSH tunnel.
    fn is_loopback(&self) -> bool {
        self.base.starts_with("http://127.0.0.1") || self.base.starts_with("http://localhost")
    }
}

/// A tool call reassembled from its deltas.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

/// One round's reply.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Round {
    pub text: String,
    pub reasoning: String,
    /// In index order; only those that got a name.
    pub tool_calls: Vec<ToolCall>,
    pub usage: Option<Value>,
    pub finish: Option<String>,
    /// When the first reasoning or answer text arrived.
    pub first_token: Option<tokio::time::Instant>,
}

/// What one SSE line held.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Piece {
    Reasoning(String),
    Content(String),
}

/// The accumulators of a reply being read.
#[derive(Debug, Default)]
pub struct Reply {
    reasoning: String,
    calls: BTreeMap<u64, ToolCall>,
    usage: Option<Value>,
    finish: Option<String>,
    first_token: Option<tokio::time::Instant>,
    done: bool,
    /// Accumulate deltas once, including text the UI never prints (tool arguments).
    output_chars: u64,
    reported: ReportedUsage,
}

impl Reply {
    /// Takes one line of the body: `None` when it is not a chunk, else what
    /// it carried to show. The text is the caller's (`answer`), so what
    /// streamed before an interruption is still there.
    pub fn line(&mut self, line: &str, answer: &mut String) -> Option<Vec<Piece>> {
        let data = line.strip_prefix("data: ")?;
        if data == "[DONE]" {
            self.done = true;
            return None;
        }
        let chunk: Value = serde_json::from_str(data).ok()?;
        let mut pieces = Vec::new();
        for choice in chunk["choices"].as_array().into_iter().flatten() {
            if let Some(finish) = choice["finish_reason"].as_str().filter(|f| !f.is_empty()) {
                self.finish = Some(finish.to_string());
            }
            let delta = &choice["delta"];
            for tc in delta["tool_calls"].as_array().into_iter().flatten() {
                let slot = self
                    .calls
                    .entry(tc["index"].as_u64().unwrap_or(0))
                    .or_default();
                if let Some(id) = nonempty(&tc["id"]) {
                    slot.id = id.to_string();
                }
                if let Some(name) = nonempty(&tc["function"]["name"]) {
                    self.output_chars += name.chars().count() as u64;
                    slot.name = name.to_string();
                }
                if let Some(arguments) = nonempty(&tc["function"]["arguments"]) {
                    self.output_chars += arguments.chars().count() as u64;
                    slot.arguments.push_str(arguments);
                }
            }
            if let Some(text) =
                nonempty(&delta["reasoning"]).or(nonempty(&delta["reasoning_content"]))
            {
                self.reasoning.push_str(text);
                self.output_chars += text.chars().count() as u64;
                pieces.push(Piece::Reasoning(text.to_string()));
            }
            if let Some(text) = nonempty(&delta["content"]) {
                self.output_chars += text.chars().count() as u64;
                answer.push_str(text);
                pieces.push(Piece::Content(text.to_string()));
            }
        }
        if !pieces.is_empty() && self.first_token.is_none() {
            self.first_token = Some(tokio::time::Instant::now());
        }
        if truthy(&chunk["usage"]) {
            self.usage = Some(chunk["usage"].clone());
            self.reported.record(&chunk["usage"], self.output_chars);
        }
        Some(pieces)
    }

    /// The round, with `answer` as its text.
    pub fn finish(self, answer: &str) -> Round {
        Round {
            text: answer.to_string(),
            reasoning: self.reasoning,
            tool_calls: self
                .calls
                .into_values()
                .filter(|c| !c.name.is_empty())
                .collect(),
            usage: self.usage,
            finish: self.finish,
            first_token: self.first_token,
        }
    }
}

fn nonempty(value: &Value) -> Option<&str> {
    value.as_str().filter(|s| !s.is_empty())
}

/// Cumulative server counters can arrive in separate chunks. Each output count
/// covers the stream only up to the character at which it was received.
#[derive(Debug, Default)]
struct ReportedUsage {
    prompt: Option<u64>,
    completion: Option<(u64, u64)>,
    total: Option<(u64, u64)>,
}

impl ReportedUsage {
    fn record(&mut self, usage: &Value, chars: u64) {
        if let Some(prompt) = usage["prompt_tokens"].as_u64().filter(|n| *n > 0) {
            self.prompt = Some(prompt);
        }
        // Some compatible servers send all-zero placeholders before accounting starts.
        if let Some(output) = usage["completion_tokens"]
            .as_u64()
            .filter(|n| *n > 0 || chars == 0)
        {
            self.completion = Some((output, chars));
            if let Some(prompt) = self.prompt {
                self.total = Some((prompt.saturating_add(output), chars));
            }
        }
        if let Some(total) = usage["total_tokens"].as_u64().filter(|n| *n > 0) {
            self.total = Some((total, chars));
        }
    }
}

/// One main-model request. SSE chunks may contain any number of tokens. Use the
/// server's cumulative usage when supplied and estimate only the uncovered text.
pub(crate) struct RequestGauge {
    prompt: u64,
    chars_per_token: f64,
    pub(crate) count: TokenCountEvent,
    pub(crate) reported_prompt: Option<u64>,
}

impl RequestGauge {
    pub(crate) fn new(count: TokenCountEvent, chars_per_token: f64) -> Self {
        Self {
            prompt: count.used,
            reported_prompt: None,
            chars_per_token,
            count,
        }
    }

    fn update(&mut self, reply: &Reply, sink: &Sink<'_>) {
        let reported = &reply.reported;
        self.reported_prompt = reported.prompt;
        let estimate_since =
            |at| ((reply.output_chars - at) as f64 / self.chars_per_token).ceil() as u64;
        let (used, estimated) = if let Some((total, at)) = reported.total {
            (
                total.saturating_add(estimate_since(at)),
                at != reply.output_chars,
            )
        } else {
            let (output, at) = reported.completion.unwrap_or((0, 0));
            let used = reported
                .prompt
                .unwrap_or(self.prompt)
                .saturating_add(output)
                .saturating_add(estimate_since(at));
            (
                used,
                reported.prompt.is_none()
                    || reported.completion.is_none()
                    || at != reply.output_chars,
            )
        };
        if (used, estimated) == (self.count.used, self.count.estimated) {
            return;
        }
        self.count.used = used;
        self.count.estimated = estimated;
        (sink.emit)(EventMsg::TokenCount(self.count.clone()));
    }
}

/// Python's truthiness of a JSON value.
fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

/// How a round reports: events to the UI, and the pod's activity file.
pub struct Sink<'a> {
    pub emit: &'a (dyn Fn(EventMsg) + Send + Sync),
    pub touch: &'a (dyn Fn() + Send + Sync),
}

impl Sink<'_> {
    fn notice(&self, level: NoticeLevel, code: &str, message: impl Into<String>) {
        (self.emit)(EventMsg::Notice(NoticeEvent {
            level,
            code: code.into(),
            message: message.into(),
        }));
    }
}

/// Sends `body` to `/v1/chat/completions` and reads the streamed reply;
/// the content goes into `answer` as it arrives. `None` when the request
/// failed or the connection was lost, after notices saying so.
pub async fn stream_once(
    endpoint: &Endpoint,
    body: &Value,
    sink: &Sink<'_>,
    answer: &mut String,
) -> Option<Round> {
    stream_with_context(endpoint, body, sink, answer, None).await
}

/// How many times a subscription's request turned away for a while is
/// sent again: Codex's `stream_max_retries` default.
const RATE_LIMIT_RETRIES: u32 = 5;

/// The longest Retry-After sat through; a longer one is reported.
const RATE_LIMIT_LONGEST: Duration = Duration::from_secs(120);

/// Added to the wait, so the request lands after the window has turned.
const RATE_LIMIT_MARGIN: Duration = Duration::from_millis(250);

/// The wait a rate-limited reply asks for, when it is short enough to sit
/// through: a 429 with Retry-After in seconds (abliteration.ai's).
fn rate_limit_wait(response: &viy_http::Response) -> Option<Duration> {
    if response.status != 429 {
        return None;
    }
    let secs: u64 = response.header("retry-after")?.trim().parse().ok()?;
    let wait = Duration::from_secs(secs);
    (wait <= RATE_LIMIT_LONGEST).then_some(wait)
}

/// Sends the request `make` builds. On a subscription a 429 that says when
/// to come back ([`rate_limit_wait`]) is waited out and sent again,
/// [`RATE_LIMIT_RETRIES`] times at most (kb d212), `waiting` told each time
/// with the reply's words, the wait and which retry it is; the pod's
/// requests go once, as rp's.
pub(crate) async fn send_patiently(
    endpoint: &Endpoint,
    make: impl Fn() -> Request,
    waiting: impl Fn(&str, Duration, u32),
) -> Result<viy_http::Response, HttpError> {
    let mut retries = 0;
    loop {
        let response = viy_http::send(endpoint.http.as_ref(), make()).await?;
        match rate_limit_wait(&response).filter(|_| endpoint.is_subscription()) {
            Some(wait) if retries < RATE_LIMIT_RETRIES => {
                retries += 1;
                let said = response.bytes().await.unwrap_or_default();
                waiting(String::from_utf8_lossy(&said).trim(), wait, retries);
                tokio::time::sleep(wait + RATE_LIMIT_MARGIN).await;
            }
            _ => return Ok(response),
        }
    }
}

/// What a request that reached nothing says, and where to look.
fn connection_failed(endpoint: &Endpoint, sink: &Sink<'_>, error: &HttpError) {
    sink.notice(
        NoticeLevel::Error,
        "connection_failed",
        format!("connection failed: {}", detail(error)),
    );
    // A loopback base URL means the traffic goes through the SSH
    // forward, and a dead forward looks exactly like a dead pod.
    if endpoint.is_loopback() {
        sink.notice(
            NoticeLevel::Info,
            "tunnel_hint",
            "The endpoint is the local end of the SSH tunnel. Check it with: viy tunnel \
             --status",
        );
    }
    if !endpoint.is_subscription() {
        sink.notice(
            NoticeLevel::Info,
            "server_hint",
            "Is the server up? viy status",
        );
    }
}

pub(crate) async fn stream_with_context(
    endpoint: &Endpoint,
    body: &Value,
    sink: &Sink<'_>,
    answer: &mut String,
    mut gauge: Option<&mut RequestGauge>,
) -> Option<Round> {
    answer.clear();
    let bytes = serde_json::to_vec(body).unwrap_or_default();
    let make = || {
        endpoint
            .request(Method::POST, "/v1/chat/completions")
            .header("Content-Type", "application/json")
            .body(bytes.clone())
            .timeouts(Duration::from_secs(15), Duration::from_secs(600))
    };
    let waiting = |said: &str, wait: Duration, retry: u32| {
        sink.notice(
            NoticeLevel::Warn,
            "rate_limited",
            format!(
                "HTTP 429: {said}: sent again in {} s ({retry}/{RATE_LIMIT_RETRIES})",
                wait.as_secs()
            ),
        );
    };
    let mut response = match send_patiently(endpoint, make, waiting).await {
        Ok(response) => response,
        Err(error) => {
            connection_failed(endpoint, sink, &error);
            return None;
        }
    };
    if response.status != 200 {
        let status = response.status;
        let bytes = response.bytes().await.unwrap_or_default();
        let text = String::from_utf8_lossy(&bytes);
        let shown: String = text.chars().take(600).collect();
        sink.notice(
            NoticeLevel::Error,
            "http_error",
            format!("HTTP {status}: {shown}"),
        );
        let hint = if endpoint.is_subscription() {
            // The route's own words say what to do.
            None
        } else if status == 401 && endpoint.backend == "openai" {
            Some("The endpoint rejected ENDPOINT_API_KEY.")
        } else if status == 401 {
            Some(
                "VLLM_API_KEY in .env does not match the running server. Restart it with viy \
                 down && viy up",
            )
        } else if status == 400 && text.to_lowercase().contains("tool") && endpoint.is_vllm {
            Some(
                "The pod was launched without --tool-call-parser. Recreate it (viy down && viy \
                 up) or use /search off",
            )
        } else {
            None
        };
        if let Some(hint) = hint {
            sink.notice(NoticeLevel::Info, "http_error_hint", hint);
        }
        return None;
    }
    let mut reply = Reply::default();
    let mut pending: Vec<u8> = Vec::new();
    loop {
        let chunk = match response.chunk().await {
            Ok(Some(chunk)) => chunk,
            Ok(None) => break,
            Err(error) => {
                // The pod or the tunnel went away mid-reply: the chat goes
                // on, and what streamed so far stays in `answer`.
                // A subscription's route says why (a usage limit, its
                // program gone).
                let why = if endpoint.is_subscription() {
                    format!("{}: {}", class_name(&error), detail(&error))
                } else {
                    class_name(&error).to_string()
                };
                sink.notice(
                    NoticeLevel::Error,
                    "connection_lost",
                    format!("connection lost mid-reply: {why}"),
                );
                if endpoint.is_loopback() {
                    sink.notice(
                        NoticeLevel::Info,
                        "tunnel_hint",
                        "Check the pod and the tunnel: viy status",
                    );
                }
                return None;
            }
        };
        pending.extend(chunk);
        while let Some(end) = pending.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = pending.drain(..=end).collect();
            if take_line(&mut reply, &line, sink, answer) {
                break;
            }
        }
        // One update per network read, including the last read before a pause.
        if let Some(gauge) = gauge.as_deref_mut() {
            gauge.update(&reply, sink);
        }
        if reply.done {
            return Some(reply.finish(answer));
        }
    }
    if !pending.is_empty() {
        take_line(&mut reply, &pending, sink, answer);
    }
    if let Some(gauge) = gauge {
        gauge.update(&reply, sink);
    }
    Some(reply.finish(answer))
}

/// Feeds one raw line to `reply`, showing what it carried; true at `[DONE]`.
fn take_line(reply: &mut Reply, line: &[u8], sink: &Sink<'_>, answer: &mut String) -> bool {
    let line = String::from_utf8_lossy(line);
    let line = line.trim_end_matches(['\n', '\r']);
    if let Some(pieces) = reply.line(line, answer) {
        // Streaming keeps the pod alive (viy reap).
        (sink.touch)();
        for piece in pieces {
            (sink.emit)(match piece {
                Piece::Reasoning(delta) => EventMsg::ReasoningContentDelta(DeltaEvent { delta }),
                Piece::Content(delta) => EventMsg::AgentMessageContentDelta(DeltaEvent { delta }),
            });
        }
    }
    reply.done
}

/// What went wrong, without the variant's own prefix.
fn detail(error: &HttpError) -> String {
    match error {
        HttpError::Timeout => "timeout".into(),
        HttpError::Connect(text) | HttpError::Network(text) | HttpError::Build(text) => {
            text.clone()
        }
    }
}

/// The error as rp names `requests`' exception classes (kb d066).
fn class_name(error: &HttpError) -> &'static str {
    match error {
        HttpError::Timeout => "Timeout",
        HttpError::Build(_) => "InvalidURL",
        HttpError::Connect(_) | HttpError::Network(_) => "ConnectionError",
    }
}

#[cfg(test)]
#[path = "stream_tests.rs"]
mod tests;
