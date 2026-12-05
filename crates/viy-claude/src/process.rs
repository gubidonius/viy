//! One Claude Code process: its stream-json on stdin and stdout, and the
//! MCP server Claude Code reaches through the relay (kb d206).
//!
//! The relay is a stdio MCP server Claude Code starts; it only joins
//! Claude Code to this side's socket ([`crate::relay`]). The MCP server is
//! here: it lists the chat's tools, and holds each `tools/call` until the
//! chat sends the call's result with its next request, matched by the
//! tool use id Claude Code puts in the call (kb f213). A result that comes
//! first waits for its call.

use std::collections::HashMap;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::PoisonError;

use serde_json::Value;
use serde_json::json;
use tokio::io::AsyncBufReadExt as _;
use tokio::io::AsyncRead;
use tokio::io::AsyncWrite;
use tokio::io::AsyncWriteExt as _;
use tokio::io::BufReader;
use tokio::net::UnixListener;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::home::SERVER;

/// What a call gets on a request that offers no tools (`tool_choice:
/// "none"`): the model asked anyway.
pub(crate) const TOOLS_OFF: &str =
    "Tools cannot be called for this reply. Answer from what you already have.";

/// A started Claude Code: its pipes, and the process when it is one.
pub(crate) struct Pipes {
    pub stdin: Box<dyn AsyncWrite + Unpin + Send>,
    pub stdout: Box<dyn AsyncRead + Unpin + Send>,
    pub stderr: Option<Box<dyn AsyncRead + Unpin + Send>>,
    pub child: Option<tokio::process::Child>,
}

/// What a process says, in order.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Event {
    /// One stream-json object from stdout.
    Line(Value),
    /// The relay went wrong; the turn cannot go on.
    Relay(String),
    /// Stdout ended: why, with what stderr said last.
    Closed(String),
}

/// The tool calls of one process.
#[derive(Default)]
pub(crate) struct Calls {
    /// Calls Claude Code made, not yet answered: their JSON-RPC ids by
    /// tool use id.
    held: HashMap<String, Value>,
    /// Results the chat sent before their call came, by tool use id.
    results: HashMap<String, Value>,
    /// The current request offers no tools.
    pub tools_off: bool,
    /// Lines to the MCP connection.
    out: Option<mpsc::UnboundedSender<String>>,
}

impl Calls {
    /// The chat's result for the call `id`: sent now, or when it comes.
    pub fn answer(&mut self, id: &str, result: Value) {
        match self.held.remove(id) {
            Some(rpc_id) => self.send(&rpc_id, result),
            None => {
                self.results.insert(id.to_string(), result);
            }
        }
    }

    fn send(&self, rpc_id: &Value, result: Value) {
        if let Some(out) = &self.out {
            let _ = out.send(json!({"jsonrpc": "2.0", "id": rpc_id, "result": result}).to_string());
        }
    }
}

/// An MCP tool result of text.
pub(crate) fn text_result(text: &str, error: bool) -> Value {
    json!({"content": [{"type": "text", "text": text}], "isError": error})
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A running process.
pub(crate) struct Proc {
    stdin: mpsc::UnboundedSender<String>,
    pub events: mpsc::UnboundedReceiver<Event>,
    pub calls: Arc<Mutex<Calls>>,
    closed: Arc<Mutex<Option<String>>>,
    tasks: Vec<JoinHandle<()>>,
    /// Its folder (socket, MCP config, seeded history), removed with it.
    dir: PathBuf,
    _child: Option<tokio::process::Child>,
}

impl Proc {
    /// Drives `pipes`, and serves MCP with `tools` on `listener`.
    pub fn new(pipes: Pipes, listener: UnixListener, tools: Vec<Value>, dir: PathBuf) -> Self {
        let (events_tx, events) = mpsc::unbounded_channel();
        let (stdin, mut lines) = mpsc::unbounded_channel::<String>();
        let calls: Arc<Mutex<Calls>> = Arc::default();
        let closed: Arc<Mutex<Option<String>>> = Arc::default();
        let stderr = Arc::new(Mutex::new(VecDeque::<String>::new()));
        let mut tasks = Vec::new();
        let mut write = pipes.stdin;
        tasks.push(tokio::spawn(async move {
            while let Some(line) = lines.recv().await {
                let sent = async {
                    write.write_all(line.as_bytes()).await?;
                    write.write_all(b"\n").await?;
                    write.flush().await
                };
                if sent.await.is_err() {
                    return;
                }
            }
        }));
        if let Some(err) = pipes.stderr {
            let stderr = Arc::clone(&stderr);
            tasks.push(tokio::spawn(async move {
                let mut lines = BufReader::new(err).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let line: String = line.chars().take(300).collect();
                    if line.trim().is_empty() {
                        continue;
                    }
                    let mut tail = lock(&stderr);
                    if tail.len() == 4 {
                        tail.pop_front();
                    }
                    tail.push_back(line);
                }
            }));
        }
        {
            let events = events_tx.clone();
            let closed = Arc::clone(&closed);
            let mut read = BufReader::new(pipes.stdout).lines();
            tasks.push(tokio::spawn(async move {
                let why = loop {
                    match read.next_line().await {
                        Ok(Some(line)) => {
                            if let Ok(v) = serde_json::from_str::<Value>(&line) {
                                let _ = events.send(Event::Line(v));
                            }
                        }
                        Ok(None) => break "Claude Code stopped".to_string(),
                        Err(e) => break format!("reading Claude Code: {e}"),
                    }
                };
                // What it said on the way out comes a moment after.
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                let tail = lock(&stderr)
                    .iter()
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(" | ");
                let why = if tail.is_empty() {
                    why
                } else {
                    format!("{why}: {tail}")
                };
                *lock(&closed) = Some(why.clone());
                let _ = events.send(Event::Closed(why));
            }));
        }
        let socket = dir.join("mcp.sock");
        tasks.push(tokio::spawn(serve(
            listener,
            socket,
            tools,
            Arc::clone(&calls),
            events_tx,
        )));
        Self {
            stdin,
            events,
            calls,
            closed,
            tasks,
            dir,
            _child: pipes.child,
        }
    }

    /// Writes one stream-json object to stdin.
    pub fn send(&self, message: &Value) {
        let _ = self.stdin.send(message.to_string());
    }

    /// Why it stopped, once it has.
    pub fn closed(&self) -> Option<String> {
        lock(&self.closed).clone()
    }
}

impl Drop for Proc {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// The MCP server, for the one connection the relay makes.
async fn serve(
    listener: UnixListener,
    socket: PathBuf,
    tools: Vec<Value>,
    calls: Arc<Mutex<Calls>>,
    events: mpsc::UnboundedSender<Event>,
) {
    let accepted = listener.accept().await;
    // Nobody else connects.
    drop(listener);
    let _ = std::fs::remove_file(&socket);
    let stream = match accepted {
        Ok((stream, _)) => stream,
        Err(e) => {
            let _ = events.send(Event::Relay(format!("the tool relay did not connect: {e}")));
            return;
        }
    };
    let (read, mut write) = stream.into_split();
    let (out, mut lines) = mpsc::unbounded_channel::<String>();
    lock(&calls).out = Some(out.clone());
    let writer = tokio::spawn(async move {
        while let Some(line) = lines.recv().await {
            let sent = async {
                write.write_all(line.as_bytes()).await?;
                write.write_all(b"\n").await?;
                write.flush().await
            };
            if sent.await.is_err() {
                return;
            }
        }
    });
    let reply = |id: &Value, result: Value| {
        let _ = out.send(json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string());
    };
    let refuse = |id: &Value, message: &str| {
        let _ = out.send(
            json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": message}})
                .to_string(),
        );
    };
    let mut read = BufReader::new(read).lines();
    while let Ok(Some(line)) = read.next_line().await {
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        // Notifications and answers need nothing.
        let (Some(id), Some(method)) = (message.get("id"), message["method"].as_str()) else {
            continue;
        };
        let params = &message["params"];
        match method {
            "initialize" => reply(
                id,
                json!({
                    "protocolVersion": params["protocolVersion"].as_str().unwrap_or("2025-06-18"),
                    "capabilities": {"tools": {"listChanged": false}},
                    "serverInfo": {"name": SERVER, "version": "1.0.0"},
                }),
            ),
            "ping" => reply(id, json!({})),
            "tools/list" => reply(id, json!({"tools": tools})),
            "tools/call" => {
                let name = params["name"].as_str().unwrap_or_default();
                let use_id = params["_meta"]["claudecode/toolUseId"].as_str();
                let offered = tools.iter().any(|t| t["name"] == name);
                let Some(use_id) = use_id.filter(|_| offered) else {
                    refuse(id, "not a call of the model's");
                    let _ = events.send(Event::Relay(format!(
                        "Claude Code called {name} on its own, not for one of the model's calls"
                    )));
                    continue;
                };
                let mut calls = lock(&calls);
                if calls.tools_off {
                    calls.send(id, text_result(TOOLS_OFF, true));
                } else if let Some(result) = calls.results.remove(use_id) {
                    calls.send(id, result);
                } else {
                    calls.held.insert(use_id.to_string(), id.clone());
                }
            }
            _ => refuse(id, "not offered"),
        }
    }
    drop(out);
    lock(&calls).out = None;
    let _ = writer.await;
}

#[cfg(test)]
#[path = "process_tests.rs"]
mod tests;
