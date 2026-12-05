//! The reply as a route reads it, and as the chat gets it back.

use std::time::Duration;

use serde_json::Value;
use serde_json::json;
use tokio::sync::mpsc;
use viy_http::Body;
use viy_http::BoxFuture;
use viy_http::HttpError;
use viy_http::Response;

/// A reply that sends nothing this long gets an SSE comment, so the
/// chat's read timeout measures silence of the route's program, not
/// thinking.
const KEEPALIVE: Duration = Duration::from_secs(30);

/// Why a request got no reply: an HTTP status and what to show, or, with
/// status 0, no connection at all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub status: u16,
    pub message: String,
}

impl Failure {
    pub fn new(status: u16, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }

    /// As the chat's HTTP client meets it.
    pub fn response(self) -> Result<Response, HttpError> {
        if self.status == 0 {
            return Err(HttpError::Connect(self.message));
        }
        Ok(Response::new(
            self.status,
            Fixed(Some(self.message.into_bytes())),
        ))
    }
}

/// The reply as it is read.
#[derive(Debug, Clone, PartialEq)]
pub enum Out {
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

/// A tool call for the chat to run.
#[derive(Debug, Clone, PartialEq)]
pub struct Call {
    pub id: String,
    pub name: String,
    /// The arguments as a JSON text.
    pub arguments: String,
}

/// The reply read from `rx`, as the chat asked for it: streamed (SSE) from
/// its first sign of life, or whole. `stopped` is what a stream fails with
/// when the route's program goes away mid-reply.
pub async fn respond(
    mut rx: mpsc::Receiver<Out>,
    stream: bool,
    stopped: &'static str,
) -> Result<Response, HttpError> {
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
                    stopped,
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

pub fn json_response(body: &Value) -> Result<Response, HttpError> {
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

/// One Chat Completions stream chunk carrying `delta`.
fn delta_chunk(delta: Value) -> Value {
    json!({"object": "chat.completion.chunk", "choices": [{"index": 0, "delta": delta}]})
}

/// The chunk that ends a reply.
fn finish_chunk(reason: &str) -> Value {
    json!({
        "object": "chat.completion.chunk",
        "choices": [{"index": 0, "delta": {}, "finish_reason": reason}],
    })
}

fn data(chunk: &Value) -> Vec<u8> {
    format!("data: {chunk}\n\n").into_bytes()
}

/// A streamed reply as Chat Completions SSE.
struct Sse {
    first: Option<Out>,
    rx: mpsc::Receiver<Out>,
    calls: usize,
    done: bool,
    stopped: &'static str,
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
                            return Err(HttpError::Network(self.stopped.into()));
                        }
                    },
                };
                match out {
                    Out::Alive => {}
                    Out::Text(t) => {
                        return Ok(Some(data(&delta_chunk(json!({"content": t})))));
                    }
                    Out::Reasoning(t) => {
                        return Ok(Some(data(&delta_chunk(json!({"reasoning_content": t})))));
                    }
                    Out::Call(call) => {
                        let index = self.calls;
                        self.calls += 1;
                        return Ok(Some(data(&delta_chunk(json!({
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
                        let mut bytes = data(&finish_chunk(finish));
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
#[path = "reply_tests.rs"]
mod tests;
