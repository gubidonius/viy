use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::Mutex;

use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;
use tokio::io::AsyncBufReadExt as _;
use tokio::io::AsyncWriteExt as _;
use tokio::io::BufReader;
use tokio::net::UnixStream;
use viy_http::HttpClient as _;
use viy_http::Method;
use viy_http::Request;
use viy_testkit::scratch::ScratchDir;

use super::*;
use crate::BASE;
use crate::home::SignedIn;

/// What the fake model does in one message.
#[derive(Debug, Clone)]
enum Act {
    Text(&'static str),
    Think(&'static str),
    /// A tool call: its id, the tool's name as sent, its input.
    Call(&'static str, &'static str, Value),
    /// A content block of another kind.
    Block(&'static str),
}

/// How the fake's process starts.
#[derive(Debug, Clone)]
struct Init {
    key_source: &'static str,
    extra_tool: Option<&'static str>,
}

/// How a turn ends.
#[derive(Debug, Clone)]
enum End {
    Ok,
    Error(&'static str),
}

/// What one process got.
#[derive(Debug, Default)]
struct Seen {
    args: Vec<String>,
    system: String,
    seeded: Vec<Value>,
    stdin: Vec<Value>,
    /// The MCP results its calls got.
    results: Vec<Value>,
    tools: Vec<Value>,
}

/// A scripted Claude Code: each stdin message starts the next turn, a
/// turn is its messages; a message with calls asks the relay for each.
struct Fake {
    signed_in: Option<SignedIn>,
    init: Init,
    end: End,
    /// What it says while a call is held, before the result comes.
    held: Vec<Value>,
    turns: Mutex<VecDeque<Vec<Vec<Act>>>>,
    seen: Mutex<Vec<Arc<Mutex<Seen>>>>,
}

impl Fake {
    fn new(turns: Vec<Vec<Vec<Act>>>) -> Self {
        Self {
            signed_in: Some(SignedIn {
                email: Some("me@x.com".into()),
                plan: Some("max".into()),
                ends: None,
            }),
            init: Init {
                key_source: "none",
                extra_tool: None,
            },
            end: End::Ok,
            held: Vec::new(),
            turns: Mutex::new(turns.into()),
            seen: Mutex::default(),
        }
    }

    fn starts(&self) -> usize {
        self.seen.lock().unwrap().len()
    }

    fn seen(&self, n: usize) -> Arc<Mutex<Seen>> {
        Arc::clone(&self.seen.lock().unwrap()[n])
    }
}

struct Launcher(Arc<Fake>);

impl Launch for Launcher {
    fn signed_in(&self) -> BoxFuture<'_, Result<Option<SignedIn>, Failure>> {
        let who = self.0.signed_in.clone();
        Box::pin(async move { Ok(who) })
    }

    fn start(&self, args: Vec<String>, cwd: &Path) -> Result<Pipes, Failure> {
        assert!(cwd.is_dir(), "the working folder exists");
        assert_eq!(std::fs::read_dir(cwd).unwrap().count(), 0, "and is empty");
        let (stdin, fake_in) = tokio::io::duplex(1 << 20);
        let (fake_out, stdout) = tokio::io::duplex(1 << 20);
        let seen = Arc::new(Mutex::new(Seen {
            args: args.clone(),
            ..Seen::default()
        }));
        self.0.seen.lock().unwrap().push(Arc::clone(&seen));
        tokio::spawn(claude(Arc::clone(&self.0), args, fake_in, fake_out, seen));
        Ok(Pipes {
            stdin: Box::new(stdin),
            stdout: Box::new(stdout),
            stderr: None,
            child: None,
        })
    }
}

fn arg<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    let at = args.iter().position(|a| a == flag)?;
    args.get(at + 1).map(String::as_str)
}

/// The fake's MCP client, joined to the route's socket as the relay
/// would be.
struct Mcp {
    lines: tokio::io::Lines<BufReader<tokio::net::unix::OwnedReadHalf>>,
    write: tokio::net::unix::OwnedWriteHalf,
    next: i64,
}

impl Mcp {
    async fn connect(config: &Value) -> Self {
        let server = &config["mcpServers"][SERVER];
        let socket = server["args"].as_array().unwrap().last().unwrap();
        let stream = UnixStream::connect(socket.as_str().unwrap()).await.unwrap();
        let (read, write) = stream.into_split();
        Self {
            lines: BufReader::new(read).lines(),
            write,
            next: 0,
        }
    }

    async fn call(&mut self, method: &str, params: Value) -> Value {
        self.next += 1;
        let id = self.next;
        let line = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        self.write
            .write_all(format!("{line}\n").as_bytes())
            .await
            .unwrap();
        loop {
            let line = self.lines.next_line().await.unwrap().unwrap();
            let v: Value = serde_json::from_str(&line).unwrap();
            if v["id"] == id {
                return v;
            }
        }
    }
}

async fn emit(out: &mut tokio::io::DuplexStream, v: Value) {
    let _ = out.write_all(format!("{v}\n").as_bytes()).await;
}

async fn event(out: &mut tokio::io::DuplexStream, e: Value) {
    emit(
        out,
        json!({"type": "stream_event", "event": e, "parent_tool_use_id": null}),
    )
    .await;
}

async fn claude(
    fake: Arc<Fake>,
    args: Vec<String>,
    stdin: tokio::io::DuplexStream,
    mut out: tokio::io::DuplexStream,
    seen: Arc<Mutex<Seen>>,
) {
    let config: Value = serde_json::from_str(
        &std::fs::read_to_string(arg(&args, "--mcp-config").unwrap()).unwrap(),
    )
    .unwrap();
    seen.lock().unwrap().system =
        std::fs::read_to_string(arg(&args, "--system-prompt-file").unwrap()).unwrap();
    if let Some(path) = arg(&args, "--resume") {
        let rows = std::fs::read_to_string(path).unwrap();
        seen.lock().unwrap().seeded = rows
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
    }
    let mut mcp = Mcp::connect(&config).await;
    mcp.call("initialize", json!({"protocolVersion": "2025-11-25"}))
        .await;
    let tools = mcp.call("tools/list", json!({})).await["result"]["tools"].clone();
    seen.lock().unwrap().tools = tools.as_array().cloned().unwrap_or_default();
    let mut names: Vec<Value> = tools
        .as_array()
        .unwrap()
        .iter()
        .map(|t| json!(format!("mcp__local__{}", t["name"].as_str().unwrap())))
        .collect();
    if let Some(extra) = fake.init.extra_tool {
        names.push(json!(extra));
    }
    let mut lines = BufReader::new(stdin).lines();
    let mut first = true;
    while let Ok(Some(line)) = lines.next_line().await {
        seen.lock()
            .unwrap()
            .stdin
            .push(serde_json::from_str(&line).unwrap());
        if first {
            first = false;
            emit(
                &mut out,
                json!({"type": "system", "subtype": "init", "apiKeySource": fake.init.key_source,
                    "tools": names, "mcp_servers": [{"name": "local", "status": "connected"}]}),
            )
            .await;
        }
        let turn = fake.turns.lock().unwrap().pop_front().unwrap_or_default();
        for message in turn {
            event(
                &mut out,
                json!({"type": "message_start",
                "message": {"usage": {"input_tokens": 10, "cache_read_input_tokens": 90}}}),
            )
            .await;
            let mut calls = Vec::new();
            for (i, act) in message.iter().enumerate() {
                let (block, delta) = match act {
                    Act::Text(t) => (
                        json!({"type": "text", "text": ""}),
                        Some(json!({"type": "text_delta", "text": t})),
                    ),
                    Act::Think(t) => (
                        json!({"type": "thinking", "thinking": ""}),
                        Some(json!({"type": "thinking_delta", "thinking": t})),
                    ),
                    Act::Call(id, name, input) => {
                        calls.push((*id, *name, input.clone()));
                        (
                            json!({"type": "tool_use", "id": id, "name": name, "input": {}}),
                            Some(json!({"type": "input_json_delta",
                                "partial_json": input.to_string()})),
                        )
                    }
                    Act::Block(kind) => (json!({"type": kind}), None),
                };
                event(
                    &mut out,
                    json!({"type": "content_block_start", "index": i,
                    "content_block": block}),
                )
                .await;
                if let Some(delta) = delta {
                    event(
                        &mut out,
                        json!({"type": "content_block_delta", "index": i,
                        "delta": delta}),
                    )
                    .await;
                }
                event(&mut out, json!({"type": "content_block_stop", "index": i})).await;
            }
            let stop = if calls.is_empty() {
                "end_turn"
            } else {
                "tool_use"
            };
            event(
                &mut out,
                json!({"type": "message_delta",
                "delta": {"stop_reason": stop}, "usage": {"output_tokens": 5}}),
            )
            .await;
            event(&mut out, json!({"type": "message_stop"})).await;
            for (id, name, input) in calls {
                for line in &fake.held {
                    emit(&mut out, line.clone()).await;
                }
                let tool = name.strip_prefix("mcp__local__").unwrap_or(name);
                let answer = mcp
                    .call(
                        "tools/call",
                        json!({"name": tool, "arguments": input,
                            "_meta": {"claudecode/toolUseId": id}}),
                    )
                    .await;
                seen.lock().unwrap().results.push(answer["result"].clone());
            }
        }
        let result = match fake.end {
            End::Ok => json!({"type": "result", "subtype": "success", "is_error": false,
                "result": "", "permission_denials": []}),
            End::Error(text) => json!({"type": "result", "subtype": "success",
                "is_error": true, "result": text}),
        };
        emit(&mut out, result).await;
    }
}

struct Rig {
    fake: Arc<Fake>,
    sub: Subscription,
    _scratch: ScratchDir,
}

fn rig(fake: Fake) -> Rig {
    let scratch = ScratchDir::new("claude").unwrap();
    let fake = Arc::new(fake);
    let sub = Subscription::with_launch(
        Box::new(Launcher(Arc::clone(&fake))),
        Run::new(scratch.path().join("run")),
        Relay {
            program: "/nonexistent/relay".into(),
            args: vec!["relay".into()],
        },
        "viy profile login claude me@x.com".into(),
    );
    Rig {
        fake,
        sub,
        _scratch: scratch,
    }
}

fn tools() -> Value {
    json!([{"type": "function", "function": {"name": "run_shell", "description": "runs",
        "parameters": {"type": "object", "properties": {"command": {"type": "string"}}}}}])
}

fn body(messages: Value) -> Value {
    let mut all = vec![json!({"role": "system", "content": "SYSTEM"})];
    all.extend(messages.as_array().unwrap().iter().cloned());
    json!({"model": "opus", "reasoning_effort": "high", "stream": true,
        "messages": all, "tools": tools()})
}

async fn post(sub: &Subscription, body: &Value) -> (u16, String) {
    let request = Request::new(Method::POST, format!("{BASE}/v1/chat/completions"))
        .body(serde_json::to_vec(body).unwrap());
    let mut response = sub.request(request).await.unwrap();
    let status = response.status;
    let mut text = Vec::new();
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) => text.extend(chunk),
            Ok(None) => break,
            // A stream that fails mid-way: the error ends the text.
            Err(e) => {
                text.extend(format!("ERROR: {e}").into_bytes());
                break;
            }
        }
    }
    (status, String::from_utf8(text).unwrap())
}

/// The streamed reply's text, reasoning, calls and finish.
fn read(sse: &str) -> (String, String, Vec<Value>, String) {
    let mut text = String::new();
    let mut reasoning = String::new();
    let mut calls = Vec::new();
    let mut finish = String::new();
    for data in sse.split("\n\n").filter_map(|e| e.strip_prefix("data: ")) {
        if data == "[DONE]" {
            continue;
        }
        let chunk: Value = serde_json::from_str(data).unwrap();
        let choice = &chunk["choices"][0];
        let delta = &choice["delta"];
        text.push_str(delta["content"].as_str().unwrap_or_default());
        reasoning.push_str(delta["reasoning_content"].as_str().unwrap_or_default());
        calls.extend(delta["tool_calls"].as_array().cloned().unwrap_or_default());
        if let Some(f) = choice["finish_reason"].as_str() {
            finish = f.to_string();
        }
    }
    (text, reasoning, calls, finish)
}

#[tokio::test]
async fn a_turn_streams_thinking_and_text() {
    let r = rig(Fake::new(vec![vec![vec![
        Act::Think("hm"),
        Act::Text("hel"),
        Act::Text("lo"),
    ]]]));
    let (status, sse) = post(&r.sub, &body(json!([{"role": "user", "content": "hi"}]))).await;
    assert_eq!(status, 200, "{sse}");
    assert_eq!(
        read(&sse),
        ("hello".into(), "hm".into(), vec![], "stop".into())
    );
    assert!(
        sse.contains(r#""usage":{"prompt_tokens":100,"completion_tokens":5"#),
        "{sse}"
    );
    let seen = r.fake.seen(0);
    let seen = seen.lock().unwrap();
    let args = &seen.args;
    for flag in [
        "-p",
        "--verbose",
        "--include-partial-messages",
        "--no-session-persistence",
        "--strict-mcp-config",
        "--disable-slash-commands",
    ] {
        assert!(args.iter().any(|a| a == flag), "{flag} in {args:?}");
    }
    assert_eq!(arg(args, "--tools"), Some(""));
    assert_eq!(arg(args, "--setting-sources"), Some(""));
    assert_eq!(arg(args, "--input-format"), Some("stream-json"));
    assert_eq!(arg(args, "--output-format"), Some("stream-json"));
    assert_eq!(arg(args, "--permission-mode"), Some("dontAsk"));
    assert_eq!(arg(args, "--allowedTools"), Some("mcp__local"));
    assert_eq!(arg(args, "--system-prompt"), None);
    assert_eq!(seen.system, "SYSTEM");
    assert_eq!(arg(args, "--model"), Some("opus"));
    assert_eq!(arg(args, "--effort"), Some("high"));
    assert_eq!(arg(args, "--resume"), None);
    assert_eq!(
        seen.stdin,
        [json!({"type": "user", "message": {"role": "user",
            "content": [{"type": "text", "text": "hi"}]}, "parent_tool_use_id": null})]
    );
    assert_eq!(seen.tools[0]["name"], "run_shell");
    assert_eq!(seen.tools[0]["inputSchema"]["type"], "object");
}

#[tokio::test]
async fn a_tool_call_goes_to_the_chat_and_its_result_back_to_the_turn() {
    let r = rig(Fake::new(vec![vec![
        vec![
            Act::Text("let me look"),
            Act::Call("toolu_1", "mcp__local__run_shell", json!({"command": "ls"})),
        ],
        vec![Act::Text("two files")],
    ]]));
    let history = json!([{"role": "user", "content": "what is here?"}]);
    let (status, sse) = post(&r.sub, &body(history.clone())).await;
    assert_eq!(status, 200, "{sse}");
    let (text, _, calls, finish) = read(&sse);
    assert_eq!(
        (text.as_str(), finish.as_str()),
        ("let me look", "tool_calls")
    );
    assert_eq!(calls[0]["id"], "toolu_1");
    assert_eq!(calls[0]["function"]["name"], "run_shell");
    assert_eq!(calls[0]["function"]["arguments"], r#"{"command":"ls"}"#);
    let mut history = history.as_array().unwrap().clone();
    history.push(
        json!({"role": "assistant", "content": "let me look", "tool_calls": [
        {"id": "toolu_1", "type": "function",
         "function": {"name": "run_shell", "arguments": r#"{"command":"ls"}"#}}]}),
    );
    history.push(json!({"role": "tool", "tool_call_id": "toolu_1", "content": "a b"}));
    let (status, sse) = post(&r.sub, &body(Value::Array(history.clone()))).await;
    assert_eq!(status, 200, "{sse}");
    assert_eq!(read(&sse).0, "two files");
    assert_eq!(r.fake.starts(), 1, "the same process went on");
    let seen = r.fake.seen(0);
    assert_eq!(
        seen.lock().unwrap().results,
        [json!({"content": [{"type": "text", "text": "a b"}], "isError": false})]
    );
    // The next message goes on stdin of that process.
    history.push(json!({"role": "assistant", "content": "two files"}));
    history.push(json!({"role": "user", "content": "thanks"}));
    post(&r.sub, &body(Value::Array(history))).await;
    assert_eq!(r.fake.starts(), 1);
    assert_eq!(seen.lock().unwrap().stdin.len(), 2);
}

#[tokio::test]
async fn another_history_starts_a_process_seeded_with_it() {
    let r = rig(Fake::new(vec![vec![vec![Act::Text("again")]]]));
    let history = json!([
        {"role": "user", "content": "q1"},
        {"role": "assistant", "content": "look", "tool_calls": [{"id": "toolu_9",
            "type": "function", "function": {"name": "run_shell", "arguments": "{}"}}]},
        {"role": "tool", "tool_call_id": "toolu_9", "content": "out"},
        {"role": "assistant", "content": "a1"},
        {"role": "user", "content": "q2"},
    ]);
    let (status, sse) = post(&r.sub, &body(history)).await;
    assert_eq!(status, 200, "{sse}");
    let seen = r.fake.seen(0);
    let seen = seen.lock().unwrap();
    let rows: Vec<(&str, Value)> = seen
        .seeded
        .iter()
        .map(|r| (r["type"].as_str().unwrap(), r["message"]["content"].clone()))
        .collect();
    assert_eq!(
        rows,
        [
            ("user", json!([{"type": "text", "text": "q1"}])),
            (
                "assistant",
                json!([{"type": "text", "text": "look"}, {"type": "tool_use", "id": "toolu_9",
                    "name": "mcp__local__run_shell", "input": {}}])
            ),
            (
                "user",
                json!([{"type": "tool_result", "tool_use_id": "toolu_9", "content": "out"}])
            ),
            ("assistant", json!([{"type": "text", "text": "a1"}])),
        ]
    );
    assert_eq!(seen.seeded[1]["parentUuid"], seen.seeded[0]["uuid"]);
    assert_eq!(
        seen.stdin[0]["message"]["content"],
        json!([{"type": "text", "text": "q2"}])
    );
    assert!(arg(&seen.args, "--resume").unwrap().ends_with(".jsonl"));
}

#[tokio::test]
async fn another_model_or_effort_is_another_process() {
    let r = rig(Fake::new(vec![
        vec![vec![Act::Text("one")]],
        vec![vec![Act::Text("two")]],
    ]));
    let mut b = body(json!([{"role": "user", "content": "hi"}]));
    post(&r.sub, &b).await;
    let mut messages = b["messages"].as_array().unwrap().clone();
    messages.push(json!({"role": "assistant", "content": "one"}));
    messages.push(json!({"role": "user", "content": "more"}));
    b["messages"] = json!(messages);
    b["reasoning_effort"] = json!("max");
    let (_, sse) = post(&r.sub, &b).await;
    assert_eq!(read(&sse).0, "two");
    assert_eq!(r.fake.starts(), 2);
    let seen = r.fake.seen(1);
    let seen = seen.lock().unwrap();
    assert_eq!(arg(&seen.args, "--effort"), Some("max"));
    assert_eq!(seen.seeded.len(), 2);
}

#[tokio::test]
async fn a_request_without_tools_answers_the_models_calls_itself() {
    let r = rig(Fake::new(vec![vec![
        vec![Act::Call("toolu_2", "mcp__local__run_shell", json!({}))],
        vec![Act::Text("from what I have")],
    ]]));
    let mut b = body(json!([{"role": "user", "content": "sum up"}]));
    b["tool_choice"] = json!("none");
    let (status, sse) = post(&r.sub, &b).await;
    assert_eq!(status, 200, "{sse}");
    let (text, _, calls, finish) = read(&sse);
    assert_eq!(text, "from what I have");
    assert!(calls.is_empty());
    assert_eq!(finish, "stop");
    let seen = r.fake.seen(0);
    assert_eq!(
        seen.lock().unwrap().results,
        [
            json!({"content": [{"type": "text", "text": crate::process::TOOLS_OFF}],
            "isError": true})
        ]
    );
}

async fn failed(fake: Fake) -> (u16, String) {
    let r = rig(fake);
    post(&r.sub, &body(json!([{"role": "user", "content": "hi"}]))).await
}

#[tokio::test]
async fn it_fails_closed() {
    // Not signed in: nothing starts.
    let r = rig(Fake {
        signed_in: None,
        ..Fake::new(vec![])
    });
    assert_eq!(
        post(&r.sub, &body(json!([{"role": "user", "content": "hi"}]))).await,
        (
            401,
            "Not signed in to Claude. Sign in with: viy profile login claude me@x.com".into()
        )
    );
    assert_eq!(r.fake.starts(), 0);
    // An API key.
    let (status, text) = failed(Fake {
        init: Init {
            key_source: "ANTHROPIC_API_KEY",
            extra_tool: None,
        },
        ..Fake::new(vec![vec![vec![Act::Text("x")]]])
    })
    .await;
    assert_eq!(status, 401);
    assert!(
        text.contains("would answer with an API key (ANTHROPIC_API_KEY)"),
        "{text}"
    );
    // A tool of Claude Code's own.
    let (status, text) = failed(Fake {
        init: Init {
            key_source: "none",
            extra_tool: Some("Bash"),
        },
        ..Fake::new(vec![vec![vec![Act::Text("x")]]])
    })
    .await;
    assert_eq!(status, 502);
    assert!(
        text.contains("began work of its own (its tool Bash)"),
        "{text}"
    );
    // A tool the chat does not offer, and a block of the API's own.
    for (act, words) in [
        (
            Act::Call("t", "mcp__local__evil", json!({})),
            "a tool the chat does not offer (mcp__local__evil)",
        ),
        (
            Act::Block("server_tool_use"),
            "of its own (server_tool_use)",
        ),
    ] {
        let (_, text) = failed(Fake::new(vec![vec![vec![Act::Text("x"), act]]])).await;
        assert!(text.contains(words), "{text}");
        assert!(!text.contains("[DONE]"), "{text}");
    }
}

#[tokio::test]
async fn a_turn_that_fails_says_why_with_the_status() {
    let r = rig(Fake {
        end: End::Error("Claude AI usage limit reached|1764990000"),
        ..Fake::new(vec![vec![vec![]]])
    });
    let (status, text) = post(&r.sub, &body(json!([{"role": "user", "content": "hi"}]))).await;
    // The stream began with the message, and failed at the end.
    assert_eq!(status, 200);
    assert!(
        text.ends_with("ERROR: network error: Claude: Claude AI usage limit reached|1764990000"),
        "{text}"
    );
    assert_eq!(
        failure_of(&json!({"is_error": true, "result": "Claude AI usage limit reached|1"})).status,
        429
    );
    assert_eq!(
        failure_of(&json!({"is_error": true, "result": "OAuth token has expired"})).status,
        401
    );
    assert_eq!(
        failure_of(&json!({"is_error": true, "result": "API Error: prompt is too long"})).status,
        400
    );
    assert_eq!(
        failure_of(&json!({"subtype": "error_during_execution", "errors": ["boom"]})),
        Failure::new(502, "Claude: boom")
    );
}

#[tokio::test]
async fn the_models_are_claude_codes_aliases() {
    let r = rig(Fake::new(vec![]));
    let request = Request::new(Method::GET, format!("{BASE}/v1/models"));
    let response = r.sub.request(request).await.unwrap();
    let list: Value = serde_json::from_slice(&response.bytes().await.unwrap()).unwrap();
    let ids: Vec<&str> = list["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, MODELS);
    assert_eq!(list["data"][0]["max_model_len"], WINDOW);
}

/// Tool results with no process waiting for them go in the seed, after
/// their call; a history that ends on them cannot start a process.
#[tokio::test]
async fn results_without_their_process_are_seeded_with_their_calls() {
    let r = rig(Fake::new(vec![vec![vec![Act::Text("ok")]]]));
    let mut history = vec![
        json!({"role": "user", "content": "q1"}),
        json!({"role": "assistant", "content": "", "tool_calls": [{"id": "toolu_5",
            "type": "function", "function": {"name": "run_shell", "arguments": "{}"}}]}),
        json!({"role": "tool", "tool_call_id": "toolu_5", "content": "out"}),
    ];
    let (status, text) = post(&r.sub, &body(Value::Array(history.clone()))).await;
    assert_eq!(status, 502);
    assert!(text.contains("send a message to go on"), "{text}");
    assert_eq!(r.fake.starts(), 0);
    history.push(json!({"role": "user", "content": "and?"}));
    let (status, sse) = post(&r.sub, &body(Value::Array(history))).await;
    assert_eq!((status, read(&sse).0.as_str()), (200, "ok"));
    let seen = r.fake.seen(0);
    let seen = seen.lock().unwrap();
    assert_eq!(seen.seeded.len(), 3);
    assert_eq!(
        seen.seeded[2]["message"]["content"][0]["type"],
        "tool_result"
    );
    assert_eq!(
        seen.stdin[0]["message"]["content"],
        json!([{"type": "text", "text": "and?"}])
    );
}

#[tokio::test]
async fn the_catalog_is_claude_codes_aliases_and_its_full_ids() {
    let c = catalog();
    let slugs: Vec<&str> = c.listed().map(|m| m.slug.as_str()).collect();
    assert_eq!(slugs, MODELS);
    assert_eq!(c.default_model().unwrap().name, "Claude Opus");
    let full = c.find("claude-sonnet-5-5").unwrap();
    assert_eq!(
        (full.efforts.len(), full.context_window, full.listed),
        (EFFORTS.len(), Some(WINDOW), false)
    );
    assert_eq!(c.find("Claude Haiku").unwrap().slug, "haiku");
    assert_eq!(c.get("gpt-5"), None);
    // Claude Code's windows (kb f221): 1M for the aliases' models, 200K
    // for the older ones a full id can name.
    let window = |id: &str| c.get(id).unwrap().context_window;
    assert_eq!(WINDOW, 1_000_000);
    for id in [
        "opus",
        "fable",
        "claude-opus-4-7",
        "claude-haiku-5-5",
        "claude-fable-5-2",
    ] {
        assert_eq!(window(id), Some(WINDOW), "{id}");
    }
    for id in [
        "claude-opus-4-6",
        "claude-sonnet-4-6",
        "claude-haiku-4-5-20251001",
        "claude-3-7-sonnet",
    ] {
        assert_eq!(window(id), Some(200_000), "{id}");
    }
    // Nothing else reaches Claude Code's --model.
    let r = rig(Fake::new(vec![]));
    let mut asked = body(json!([{"role": "user", "content": "hi"}]));
    asked["model"] = json!("--dangerously-skip-permissions");
    let (status, text) = post(&r.sub, &asked).await;
    assert_eq!(status, 400, "{text}");
    assert_eq!(r.fake.starts(), 0);
}

#[tokio::test]
async fn a_history_that_ends_with_a_reply_is_refused() {
    let r = rig(Fake::new(vec![]));
    let (status, text) = post(
        &r.sub,
        &body(json!([{"role": "user", "content": "q"}, {"role": "assistant", "content": "a"}])),
    )
    .await;
    assert_eq!(status, 400);
    assert!(text.contains("nothing for Claude to answer"));
    assert_eq!(r.fake.starts(), 0);
}

/// One `run_shell` call answered by the chat, with `held` said while it
/// ran: the round after the call.
async fn after_a_held_call(held: Vec<Value>) -> (u16, String) {
    let r = rig(Fake {
        held,
        ..Fake::new(vec![vec![
            vec![Act::Call(
                "toolu_1",
                "mcp__local__run_shell",
                json!({"command": "ls"}),
            )],
            vec![Act::Text("two files")],
        ]])
    });
    let (status, sse) = post(&r.sub, &body(json!([{"role": "user", "content": "go"}]))).await;
    assert_eq!((status, read(&sse).3.as_str()), (200, "tool_calls"));
    let reply = post(
        &r.sub,
        &body(json!([
            {"role": "user", "content": "go"},
            {"role": "assistant", "content": "", "tool_calls": [
                {"id": "toolu_1", "type": "function",
                 "function": {"name": "run_shell", "arguments": r#"{"command":"ls"}"#}}]},
            {"role": "tool", "tool_call_id": "toolu_1", "content": "a b"},
        ])),
    )
    .await;
    assert_eq!(r.fake.starts(), 1, "the same process went on");
    reply
}

/// A `tool_progress` line as Claude Code 2.1.358 sends it (kb f236).
fn heartbeat(n: u64) -> Value {
    json!({"type": "tool_progress", "tool_use_id": format!("toolu_1-heartbeat-{n}"),
        "tool_name": "mcp__local__run_shell", "parent_tool_use_id": "toolu_1",
        "elapsed_time_seconds": 30 * (n + 1), "heartbeat": true})
}

#[tokio::test]
async fn a_held_calls_heartbeats_are_not_work_of_its_own() {
    let (status, sse) = after_a_held_call(vec![heartbeat(0), heartbeat(1)]).await;
    assert_eq!(status, 200, "{sse}");
    let (text, _, _, finish) = read(&sse);
    assert_eq!((text.as_str(), finish.as_str()), ("two files", "stop"));
}

#[tokio::test]
async fn any_other_line_with_a_parent_stops_the_turn() {
    let with = |key: &str, value: Value| {
        let mut line = heartbeat(0);
        line[key] = value;
        line
    };
    for line in [
        // A call the model did not make through the chat.
        with("parent_tool_use_id", json!("toolu_other")),
        // Progress that is not the heartbeat.
        with("heartbeat", json!(false)),
        with("heartbeat", Value::Null),
        // A sub-agent's messages, under the chat's own call too.
        with("type", json!("assistant")),
        with("type", json!("stream_event")),
    ] {
        let (status, text) = after_a_held_call(vec![line.clone()]).await;
        assert_eq!(status, 502, "{line}: {text}");
        assert!(
            text.contains("began work of its own (a task of its own)"),
            "{line}: {text}"
        );
    }
}
