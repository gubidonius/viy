//! JSON-RPC with the app-server: one JSON object per line each way, no
//! `"jsonrpc"` field (codex-rs `app-server/README.md`). Responses go to the
//! request that waits for them; notifications and the server's own requests
//! go to the thread their `threadId` names, or nowhere. A server request no
//! thread takes is refused at once: the chat answers only what it asked for.

use std::collections::HashMap;
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::PoisonError;
use std::sync::atomic::AtomicI64;
use std::sync::atomic::Ordering;

use serde_json::Value;
use serde_json::json;
use tokio::io::AsyncBufReadExt as _;
use tokio::io::AsyncRead;
use tokio::io::AsyncWrite;
use tokio::io::AsyncWriteExt as _;
use tokio::io::BufReader;
use tokio::sync::mpsc;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

/// What the server sends a thread.
#[derive(Debug, Clone, PartialEq)]
pub enum Incoming {
    Notification {
        method: String,
        params: Value,
    },
    /// Answered with [`Rpc::respond`] or [`Rpc::refuse`].
    Request {
        id: Value,
        method: String,
        params: Value,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RpcError {
    /// The server's error answer.
    #[error("{message}")]
    Server { code: i64, message: String },
    /// The connection ended.
    #[error("{0}")]
    Closed(String),
}

type Pending = HashMap<i64, oneshot::Sender<Result<Value, RpcError>>>;
type Routes = HashMap<String, mpsc::UnboundedSender<Incoming>>;

/// The last lines the server wrote to stderr, for when it stops.
#[derive(Debug, Default)]
pub struct Stderr(Mutex<VecDeque<String>>);

impl Stderr {
    const KEEP: usize = 4;

    fn push(&self, line: &str) {
        let line: String = strip_ansi(line).chars().take(300).collect();
        if line.trim().is_empty() {
            return;
        }
        let mut lines = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if lines.len() == Self::KEEP {
            lines.pop_front();
        }
        lines.push_back(line);
    }

    fn tail(&self) -> String {
        let lines = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        lines.iter().cloned().collect::<Vec<_>>().join(" | ")
    }
}

/// One connection to an app-server.
pub struct Rpc {
    out: mpsc::UnboundedSender<String>,
    pending: Arc<Mutex<Pending>>,
    routes: Arc<Mutex<Routes>>,
    closed: Arc<Mutex<Option<String>>>,
    next: AtomicI64,
    tasks: Vec<JoinHandle<()>>,
    /// The process, killed when the connection is dropped.
    _child: Option<tokio::process::Child>,
}

impl Rpc {
    /// A connection over `read` and `write`; `child` is the server's
    /// process, if it is one, and `stderr` what it says there.
    pub fn new(
        read: impl AsyncRead + Unpin + Send + 'static,
        write: impl AsyncWrite + Unpin + Send + 'static,
        child: Option<tokio::process::Child>,
        stderr: Arc<Stderr>,
    ) -> Self {
        let (out, mut lines) = mpsc::unbounded_channel::<String>();
        let pending: Arc<Mutex<Pending>> = Arc::default();
        let routes: Arc<Mutex<Routes>> = Arc::default();
        let closed: Arc<Mutex<Option<String>>> = Arc::default();
        let writer = tokio::spawn(async move {
            let mut write = write;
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
        let reader = {
            let pending = Arc::clone(&pending);
            let routes = Arc::clone(&routes);
            let closed = Arc::clone(&closed);
            let out = out.clone();
            tokio::spawn(async move {
                let mut reader = BufReader::new(read).lines();
                let why = loop {
                    match reader.next_line().await {
                        Ok(Some(line)) => dispatch(&line, &pending, &routes, &out),
                        Ok(None) => break "the Codex app-server stopped".to_string(),
                        Err(e) => break format!("reading the Codex app-server: {e}"),
                    }
                };
                let tail = stderr.tail();
                let why = if tail.is_empty() {
                    why
                } else {
                    format!("{why}: {tail}")
                };
                *closed.lock().unwrap_or_else(PoisonError::into_inner) = Some(why.clone());
                for (_, waiting) in pending
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .drain()
                {
                    let _ = waiting.send(Err(RpcError::Closed(why.clone())));
                }
                // Each thread sees its channel end.
                routes
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .clear();
            })
        };
        Self {
            out,
            pending,
            routes,
            closed,
            next: AtomicI64::new(1),
            tasks: vec![writer, reader],
            _child: child,
        }
    }

    /// Why the connection ended, once it has.
    pub fn closed(&self) -> Option<String> {
        self.closed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub async fn request(&self, method: &str, params: Value) -> Result<Value, RpcError> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id, tx);
        if let Some(why) = self.closed() {
            self.pending
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&id);
            return Err(RpcError::Closed(why));
        }
        let _ = self
            .out
            .send(json!({"id": id, "method": method, "params": params}).to_string());
        rx.await.unwrap_or_else(|_| {
            Err(RpcError::Closed(
                self.closed()
                    .unwrap_or_else(|| "the Codex app-server stopped".into()),
            ))
        })
    }

    pub fn notify(&self, method: &str, params: Value) {
        let _ = self
            .out
            .send(json!({"method": method, "params": params}).to_string());
    }

    /// Answers the server's request `id`.
    pub fn respond(&self, id: &Value, result: Value) {
        let _ = self
            .out
            .send(json!({"id": id, "result": result}).to_string());
    }

    /// Refuses the server's request `id`.
    pub fn refuse(&self, id: &Value, message: &str) {
        refuse(&self.out, id, message);
    }

    /// What the server sends about `thread` from now on.
    pub fn subscribe(&self, thread: &str) -> mpsc::UnboundedReceiver<Incoming> {
        let (tx, rx) = mpsc::unbounded_channel();
        if self.closed().is_none() {
            self.routes
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(thread.to_string(), tx);
        }
        rx
    }

    pub fn unsubscribe(&self, thread: &str) {
        self.routes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(thread);
    }
}

impl Drop for Rpc {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

fn refuse(out: &mpsc::UnboundedSender<String>, id: &Value, message: &str) {
    let _ = out.send(json!({"id": id, "error": {"code": -32601, "message": message}}).to_string());
}

/// Takes one line from the server.
fn dispatch(
    line: &str,
    pending: &Mutex<Pending>,
    routes: &Mutex<Routes>,
    out: &mpsc::UnboundedSender<String>,
) {
    let Ok(Value::Object(mut msg)) = serde_json::from_str::<Value>(line) else {
        return;
    };
    let method = msg
        .get("method")
        .and_then(Value::as_str)
        .map(str::to_string);
    let id = msg.remove("id");
    let params = msg.remove("params").unwrap_or(Value::Null);
    match (method, id) {
        (None, Some(id)) => {
            let Some(id) = id.as_i64() else {
                return;
            };
            let Some(waiting) = pending
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&id)
            else {
                return;
            };
            let answer = match msg.remove("error") {
                Some(error) => Err(RpcError::Server {
                    code: error["code"].as_i64().unwrap_or(0),
                    message: error["message"]
                        .as_str()
                        .unwrap_or("the Codex app-server refused the request")
                        .to_string(),
                }),
                None => Ok(msg.remove("result").unwrap_or(Value::Null)),
            };
            let _ = waiting.send(answer);
        }
        (Some(method), id) => {
            let thread = params["threadId"].as_str().map(str::to_string);
            let route = thread.and_then(|t| {
                routes
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .get(&t)
                    .cloned()
            });
            let incoming = match id {
                Some(id) => Incoming::Request { id, method, params },
                None => Incoming::Notification { method, params },
            };
            let unrouted = match route {
                Some(route) => route.send(incoming).err().map(|e| e.0),
                None => Some(incoming),
            };
            // Nobody asked for it: a request is refused, a notification
            // dropped.
            if let Some(Incoming::Request { id, method, .. }) = unrouted {
                refuse(out, &id, &format!("{method} is not handled by this client"));
            }
        }
        (None, None) => {}
    }
}

/// `text` without terminal escape sequences.
fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for c in chars.by_ref() {
                    if c.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
            continue;
        }
        out.push(c);
    }
    out
}

/// Starts `cmd` (an app-server) and connects to it.
pub fn spawn(mut cmd: tokio::process::Command) -> std::io::Result<Rpc> {
    let mut child = cmd.spawn()?;
    let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        return Err(std::io::Error::other("the app-server's stdio is not piped"));
    };
    let stderr = Arc::new(Stderr::default());
    if let Some(err) = child.stderr.take() {
        let stderr = Arc::clone(&stderr);
        tokio::spawn(async move {
            let mut lines = BufReader::new(err).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                stderr.push(&line);
            }
        });
    }
    Ok(Rpc::new(stdout, stdin, Some(child), stderr))
}

#[cfg(test)]
#[path = "rpc_tests.rs"]
mod tests;
