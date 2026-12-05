use std::collections::HashSet;
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;

use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;
use tokio::io::AsyncBufReadExt as _;
use tokio::io::AsyncWriteExt as _;
use tokio::io::BufReader;
use viy_http::HttpClient as _;
use viy_http::Method;
use viy_http::Request;

use super::*;
use crate::BASE;

/// What the fake model does in one response.
#[derive(Debug, Clone)]
enum Act {
    Text(&'static str),
    Reason(&'static str),
    Call(&'static str, &'static str, &'static str),
    /// An item of Codex's own.
    Item(&'static str),
    /// A server request other than a tool call.
    Ask(&'static str),
    Fail(Value),
    Pause(u64),
}

/// A scripted app-server: each turn/start takes the next turn's responses.
struct Fake {
    signed_in: bool,
    turns: Mutex<VecDeque<Vec<Vec<Act>>>>,
    /// Every message the client sent.
    log: Mutex<Vec<Value>>,
}

impl Fake {
    fn new(turns: Vec<Vec<Vec<Act>>>) -> Arc<Self> {
        Arc::new(Self {
            signed_in: true,
            turns: Mutex::new(turns.into()),
            log: Mutex::default(),
        })
    }

    fn sent(&self, method: &str) -> Vec<Value> {
        self.log
            .lock()
            .unwrap()
            .iter()
            .filter(|m| m["method"] == method)
            .map(|m| m["params"].clone())
            .collect()
    }

    /// The client's answers to the fake's requests.
    fn answers(&self) -> Vec<Value> {
        self.log
            .lock()
            .unwrap()
            .iter()
            .filter(|m| m.get("method").is_none())
            .cloned()
            .collect()
    }
}

struct Turn {
    thread: String,
    id: String,
    responses: VecDeque<Vec<Act>>,
    pending: HashSet<i64>,
}

async fn serve(fake: Arc<Fake>, io: tokio::io::DuplexStream) {
    let (read, mut write) = tokio::io::split(io);
    let mut lines = BufReader::new(read).lines();
    let mut threads = 0;
    let mut turns = 0;
    let mut next_request = 1000;
    let mut turn: Option<Turn> = None;
    while let Ok(Some(line)) = lines.next_line().await {
        let msg: Value = serde_json::from_str(&line).unwrap();
        fake.log.lock().unwrap().push(msg.clone());
        let reply = |result: Value| json!({"id": msg["id"], "result": result});
        let mut out = Vec::new();
        match msg["method"].as_str() {
            Some("initialize") => out.push(reply(json!({"userAgent": "x"}))),
            Some("account/read") => out.push(reply(if fake.signed_in {
                json!({"account": {"type": "chatgpt", "email": null, "planType": "plus"}, "requiresOpenaiAuth": true})
            } else {
                json!({"account": null, "requiresOpenaiAuth": true})
            })),
            Some("thread/start") => {
                threads += 1;
                out.push(reply(json!({"thread": {"id": format!("t{threads}")}})));
            }
            Some("turn/start") => {
                turns += 1;
                let id = format!("u{turns}");
                out.push(reply(json!({"turn": {"id": id, "status": "inProgress"}})));
                turn = Some(Turn {
                    thread: msg["params"]["threadId"].as_str().unwrap().into(),
                    id,
                    responses: fake.turns.lock().unwrap().pop_front().unwrap_or_default().into(),
                    pending: HashSet::new(),
                });
                send_all(&mut write, &out).await;
                out.clear();
                respond_turn(&mut write, &mut turn, &mut next_request).await;
            }
            Some("turn/interrupt") => {
                out.push(reply(json!({})));
                if let Some(t) = turn.take() {
                    out.push(json!({"method": "turn/completed", "params": {
                        "threadId": t.thread, "turn": {"id": t.id, "status": "interrupted"}}}));
                }
            }
            Some(_) if msg.get("id").is_some() => out.push(reply(json!({}))),
            Some(_) => {}
            None => {
                // The client's answer to a tool call.
                if let Some(t) = turn.as_mut() {
                    t.pending.remove(&msg["id"].as_i64().unwrap());
                    if t.pending.is_empty() {
                        send_all(&mut write, &out).await;
                        respond_turn(&mut write, &mut turn, &mut next_request).await;
                    }
                }
            }
        }
        send_all(&mut write, &out).await;
    }
}

async fn send_all(write: &mut (impl tokio::io::AsyncWrite + Unpin), msgs: &[Value]) {
    for m in msgs {
        write.write_all(format!("{m}\n").as_bytes()).await.unwrap();
    }
    write.flush().await.unwrap();
}

/// Plays the turn's next response; ends the turn when it calls no tool.
async fn respond_turn(
    write: &mut (impl tokio::io::AsyncWrite + Unpin),
    turn: &mut Option<Turn>,
    next_request: &mut i64,
) {
    let Some(t) = turn.as_mut() else { return };
    let acts = t.responses.pop_front().unwrap_or_default();
    let (thread, turn_id) = (t.thread.clone(), t.id.clone());
    let note = |method: &str, mut params: Value| {
        params["threadId"] = json!(thread);
        params["turnId"] = json!(turn_id);
        json!({"method": method, "params": params})
    };
    for act in acts {
        let msg = match act {
            Act::Text(s) => note(
                "item/agentMessage/delta",
                json!({"itemId": "m1", "delta": s}),
            ),
            Act::Reason(s) => note(
                "item/reasoning/summaryTextDelta",
                json!({"itemId": "r1", "summaryIndex": 0, "delta": s}),
            ),
            Act::Call(id, tool, args) => {
                *next_request += 1;
                t.pending.insert(*next_request);
                let mut m = note(
                    "item/tool/call",
                    json!({"callId": id, "tool": tool, "arguments": serde_json::from_str::<Value>(args).unwrap(), "namespace": null}),
                );
                m["id"] = json!(*next_request);
                m
            }
            Act::Item(kind) => note("item/started", json!({"item": {"type": kind, "id": "x"}})),
            Act::Ask(method) => {
                *next_request += 1;
                let mut m = note(method, json!({}));
                m["id"] = json!(*next_request);
                m
            }
            Act::Fail(error) => {
                let m = note(
                    "turn/completed",
                    json!({"turn": {"id": turn_id, "status": "failed", "error": error}}),
                );
                send_all(write, &[m]).await;
                *turn = None;
                return;
            }
            Act::Pause(ms) => {
                tokio::time::sleep(Duration::from_millis(ms)).await;
                continue;
            }
        };
        send_all(write, &[msg]).await;
    }
    if t.pending.is_empty() {
        let usage = note(
            "thread/tokenUsage/updated",
            json!({"tokenUsage": {"last": {"inputTokens": 100, "cachedInputTokens": 40,
                "outputTokens": 20, "reasoningOutputTokens": 5, "totalTokens": 120},
                "total": {}, "modelContextWindow": 258400}}),
        );
        let done = note(
            "turn/completed",
            json!({"turn": {"id": turn_id, "status": "completed"}}),
        );
        send_all(write, &[usage, done]).await;
        *turn = None;
    }
}

struct FakeLaunch(Arc<Fake>);

impl Launch for FakeLaunch {
    fn catalog(&self) -> BoxFuture<'_, Result<Catalog, Failure>> {
        Box::pin(async {
            Ok(crate::catalog::parse(&json!({"models": [{
                "slug": "gpt-test", "display_name": "GPT Test", "priority": 1,
                "visibility": "list", "context_window": 272000,
                "effective_context_window_percent": 95,
                "default_reasoning_level": "medium",
                "supported_reasoning_levels": [{"effort": "low"}, {"effort": "medium"}, {"effort": "xhigh"}],
            }]}))
            .unwrap())
        })
    }

    fn connect(&self) -> BoxFuture<'_, Result<Rpc, Failure>> {
        let fake = Arc::clone(&self.0);
        Box::pin(async move {
            let (client, server) = tokio::io::duplex(1 << 20);
            tokio::spawn(serve(fake, server));
            let (read, write) = tokio::io::split(client);
            Ok(Rpc::new(read, write, None, Arc::default()))
        })
    }
}

fn client(fake: &Arc<Fake>) -> Subscription {
    Subscription::with_launch(
        Box::new(FakeLaunch(Arc::clone(fake))),
        Duration::from_millis(50),
    )
}

const TOOLS: &str = r#"[{"type": "function", "function": {"name": "read_file",
    "description": "Read a file.", "parameters": {"type": "object",
    "properties": {"path": {"type": "string"}}}}}]"#;

fn body(messages: Value) -> Value {
    json!({
        "model": "gpt-test",
        "messages": messages,
        "stream": true,
        "tools": serde_json::from_str::<Value>(TOOLS).unwrap(),
        "tool_choice": "auto",
        "reasoning_effort": "xhigh",
    })
}

async fn post(client: &Subscription, body: &Value) -> (u16, Vec<u8>) {
    let request = Request::new(Method::POST, format!("{BASE}/v1/chat/completions"))
        .body(body.to_string().into_bytes());
    let response = client.request(request).await.unwrap();
    let status = response.status;
    (status, response.bytes().await.unwrap_or_default())
}

/// The SSE `data:` chunks of a reply.
fn chunks(bytes: &[u8]) -> Vec<Value> {
    String::from_utf8_lossy(bytes)
        .lines()
        .filter_map(|l| l.strip_prefix("data: "))
        .map(|d| {
            if d == "[DONE]" {
                json!("[DONE]")
            } else {
                serde_json::from_str(d).unwrap()
            }
        })
        .collect()
}

/// (content, reasoning, tool call ids, finish) of a streamed reply.
fn reply(bytes: &[u8]) -> (String, String, Vec<String>, String) {
    let mut out = (String::new(), String::new(), Vec::new(), String::new());
    for c in chunks(bytes) {
        let choice = &c["choices"][0];
        if let Some(t) = choice["delta"]["content"].as_str() {
            out.0.push_str(t);
        }
        if let Some(t) = choice["delta"]["reasoning_content"].as_str() {
            out.1.push_str(t);
        }
        for call in choice["delta"]["tool_calls"]
            .as_array()
            .into_iter()
            .flatten()
        {
            out.2.push(call["id"].as_str().unwrap().to_string());
        }
        if let Some(f) = choice["finish_reason"].as_str() {
            out.3 = f.to_string();
        }
    }
    out
}

fn user(text: &str) -> Value {
    json!({"role": "user", "content": text})
}

#[tokio::test]
async fn an_answer_streams_as_chat_completions() {
    let fake = Fake::new(vec![vec![vec![
        Act::Reason("thinking"),
        Act::Text("Hello"),
        Act::Text(" there"),
    ]]]);
    let (status, bytes) = post(
        &client(&fake),
        &body(json!([{"role": "system", "content": "SYSTEM"}, user("hi")])),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(
        reply(&bytes),
        (
            "Hello there".into(),
            "thinking".into(),
            vec![],
            "stop".into()
        )
    );
    let all = chunks(&bytes);
    assert_eq!(all[all.len() - 2]["usage"]["prompt_tokens"], 100);
    assert_eq!(all[all.len() - 1], json!("[DONE]"));
    let start = &fake.sent("thread/start")[0];
    assert_eq!(start["baseInstructions"], "SYSTEM");
    assert_eq!(start["ephemeral"], true);
    assert_eq!(start["environments"], json!([]));
    assert_eq!(start["dynamicTools"][0]["name"], "read_file");
    assert_eq!(start["dynamicTools"][0]["inputSchema"]["type"], "object");
    let turn = &fake.sent("turn/start")[0];
    assert_eq!(
        turn["input"],
        json!([{"type": "text", "text": "hi", "text_elements": []}])
    );
    assert_eq!(turn["effort"], "xhigh");
    assert_eq!(turn["model"], "gpt-test");
    assert!(fake.sent("thread/inject_items").is_empty());
    let init = &fake.sent("initialize")[0];
    assert!(!init.to_string().to_lowercase().contains("viy"));
}

#[tokio::test]
async fn tool_results_continue_the_same_turn() {
    let fake = Fake::new(vec![
        vec![
            vec![
                Act::Text("Let me look."),
                Act::Call("c1", "read_file", r#"{"path": "a"}"#),
            ],
            vec![Act::Text("It says hello.")],
        ],
        vec![vec![Act::Text("Bye.")]],
    ]);
    let c = client(&fake);
    let mut history = vec![json!({"role": "system", "content": "S"}), user("read a")];
    let (_, bytes) = post(&c, &body(json!(history))).await;
    assert_eq!(
        reply(&bytes),
        (
            "Let me look.".into(),
            String::new(),
            vec!["c1".into()],
            "tool_calls".into()
        )
    );
    // A tool round carries no usage: Codex counts only once it is answered.
    assert!(chunks(&bytes).iter().all(|c| c.get("usage").is_none()));
    history.push(json!({"role": "assistant", "content": "Let me look.", "tool_calls": [
        {"id": "c1", "type": "function", "function": {"name": "read_file", "arguments": "{\"path\":\"a\"}"}}]}));
    history.push(json!({"role": "tool", "tool_call_id": "c1", "content": "hello"}));
    let (_, bytes) = post(&c, &body(json!(history))).await;
    assert_eq!(reply(&bytes).0, "It says hello.");
    assert_eq!(reply(&bytes).3, "stop");
    let answer = &fake.answers()[0];
    assert_eq!(
        answer["result"],
        json!({"contentItems": [{"type": "inputText", "text": "hello"}], "success": true})
    );
    // The next message goes on in the same thread.
    history.push(json!({"role": "assistant", "content": "It says hello."}));
    history.push(user("thanks"));
    let (_, bytes) = post(&c, &body(json!(history))).await;
    assert_eq!(reply(&bytes).0, "Bye.");
    assert_eq!(fake.sent("thread/start").len(), 1);
    assert_eq!(fake.sent("turn/start").len(), 2);
    assert_eq!(fake.sent("turn/start")[1]["input"][0]["text"], "thanks");
    assert!(fake.sent("thread/inject_items").is_empty());
}

#[tokio::test]
async fn another_history_starts_a_thread_with_the_earlier_messages() {
    let fake = Fake::new(vec![vec![vec![Act::Text("ok")]]]);
    let history = json!([
        {"role": "system", "content": "S"},
        user("first"),
        {"role": "assistant", "content": "", "tool_calls": [
            {"id": "c0", "type": "function", "function": {"name": "read_file", "arguments": "{}"}}]},
        {"role": "tool", "tool_call_id": "c0", "content": "out"},
        {"role": "assistant", "content": "answer"},
        {"role": "user", "content": [{"type": "text", "text": "look"},
            {"type": "image_url", "image_url": {"url": "data:image/png;base64,AAAA"}}]},
    ]);
    let (status, _) = post(&client(&fake), &body(history)).await;
    assert_eq!(status, 200);
    let injected = &fake.sent("thread/inject_items")[0]["items"];
    assert_eq!(
        *injected,
        json!([
            {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "first"}]},
            {"type": "function_call", "call_id": "c0", "name": "read_file", "arguments": "{}"},
            {"type": "function_call_output", "call_id": "c0", "output": "out"},
            {"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "answer"}]},
        ])
    );
    assert_eq!(
        fake.sent("turn/start")[0]["input"],
        json!([
            {"type": "text", "text": "look", "text_elements": []},
            {"type": "image", "url": "data:image/png;base64,AAAA"},
        ])
    );
}

#[tokio::test]
async fn a_one_request_notice_does_not_end_the_thread() {
    let fake = Fake::new(vec![
        vec![
            vec![Act::Call("c1", "read_file", "{}")],
            vec![Act::Text("final")],
        ],
        vec![vec![Act::Text("next")]],
    ]);
    let c = client(&fake);
    let mut history = vec![user("go")];
    post(&c, &body(json!(history))).await;
    history.push(json!({"role": "assistant", "content": "", "tool_calls": [
        {"id": "c1", "type": "function", "function": {"name": "read_file", "arguments": "{}"}}]}));
    // The chat's last-round notice rides on the last message once.
    let mut capped = history.clone();
    capped.push(json!({"role": "tool", "tool_call_id": "c1",
        "content": "data\n\n[viy: tool-call budget for this turn is used up.]"}));
    post(&c, &body(json!(capped))).await;
    assert_eq!(
        fake.answers()[0]["result"]["contentItems"][0]["text"],
        "data\n\n[viy: tool-call budget for this turn is used up.]"
    );
    history.push(json!({"role": "tool", "tool_call_id": "c1", "content": "data"}));
    history.push(json!({"role": "assistant", "content": "final"}));
    history.push(user("more"));
    let (_, bytes) = post(&c, &body(json!(history))).await;
    assert_eq!(reply(&bytes).0, "next");
    assert_eq!(fake.sent("thread/start").len(), 1);
}

#[tokio::test]
async fn a_call_that_comes_late_is_the_next_round() {
    let fake = Fake::new(vec![vec![
        vec![
            Act::Call("c1", "read_file", "{}"),
            Act::Pause(250),
            Act::Call("c2", "read_file", "{}"),
        ],
        vec![Act::Text("both read")],
    ]]);
    let c = client(&fake);
    let call = |id: &str| {
        json!({"role": "assistant", "content": "", "tool_calls": [
            {"id": id, "type": "function", "function": {"name": "read_file", "arguments": "{}"}}]})
    };
    let result = |id: &str| json!({"role": "tool", "tool_call_id": id, "content": id});
    let mut history = vec![user("go")];
    let (_, bytes) = post(&c, &body(json!(history))).await;
    assert_eq!(reply(&bytes).2, vec!["c1".to_string()]);
    history.extend([call("c1"), result("c1")]);
    let (_, bytes) = post(&c, &body(json!(history))).await;
    assert_eq!(reply(&bytes).2, vec!["c2".to_string()]);
    assert_eq!(reply(&bytes).3, "tool_calls");
    history.extend([call("c2"), result("c2")]);
    let (_, bytes) = post(&c, &body(json!(history))).await;
    assert_eq!(reply(&bytes).0, "both read");
    assert_eq!(fake.answers().len(), 2);
}

#[tokio::test]
async fn codex_working_on_its_own_stops_the_turn() {
    let fake = Fake::new(vec![vec![vec![Act::Item("commandExecution")]]]);
    let (status, bytes) = post(&client(&fake), &body(json!([user("hi")]))).await;
    assert_eq!(status, 502);
    assert!(
        String::from_utf8_lossy(&bytes).contains("commandExecution"),
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(fake.sent("turn/interrupt").len(), 1);
}

#[tokio::test]
async fn any_other_request_from_codex_is_refused() {
    let fake = Fake::new(vec![vec![vec![Act::Ask(
        "item/commandExecution/requestApproval",
    )]]]);
    let (status, bytes) = post(&client(&fake), &body(json!([user("hi")]))).await;
    assert_eq!(status, 502);
    assert!(String::from_utf8_lossy(&bytes).contains("requestApproval"));
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(fake.answers().iter().any(|a| a["error"].is_object()));
    assert_eq!(fake.sent("turn/interrupt").len(), 1);
}

#[tokio::test]
async fn a_tool_the_chat_does_not_offer_is_refused() {
    let fake = Fake::new(vec![vec![vec![Act::Call("c1", "apply_patch", "{}")]]]);
    let (status, bytes) = post(&client(&fake), &body(json!([user("hi")]))).await;
    assert_eq!(status, 502);
    assert!(String::from_utf8_lossy(&bytes).contains("apply_patch"));
}

#[tokio::test]
async fn no_tools_this_request_answers_a_call_itself() {
    let fake = Fake::new(vec![vec![
        vec![Act::Call("c1", "read_file", "{}")],
        vec![Act::Text("from what I have")],
    ]]);
    let mut request = body(json!([user("hi")]));
    request["tool_choice"] = json!("none");
    let (_, bytes) = post(&client(&fake), &request).await;
    assert_eq!(
        reply(&bytes),
        (
            "from what I have".into(),
            String::new(),
            vec![],
            "stop".into()
        )
    );
    assert_eq!(fake.answers()[0]["result"]["success"], false);
}

#[tokio::test]
async fn signed_out_is_401() {
    let fake = Arc::new(Fake {
        signed_in: false,
        turns: Mutex::default(),
        log: Mutex::default(),
    });
    let (status, bytes) = post(&client(&fake), &body(json!([user("hi")]))).await;
    assert_eq!(status, 401);
    assert!(String::from_utf8_lossy(&bytes).contains("viy login"));
    assert!(fake.sent("thread/start").is_empty());
}

#[tokio::test]
async fn a_usage_limit_is_429_with_chatgpts_words() {
    let fake = Fake::new(vec![vec![vec![Act::Fail(json!({
        "message": "You've hit your usage limit.", "codexErrorInfo": "usageLimitExceeded"}))]]]);
    let (status, bytes) = post(&client(&fake), &body(json!([user("hi")]))).await;
    assert_eq!(status, 429);
    assert_eq!(
        String::from_utf8_lossy(&bytes),
        "ChatGPT: You've hit your usage limit."
    );
}

#[tokio::test]
async fn a_request_not_streamed_gets_one_json_reply() {
    let fake = Fake::new(vec![vec![vec![Act::Text("A Short Title")]]]);
    let request = json!({"model": "gpt-test", "stream": false, "max_tokens": 20,
        "messages": [user("name this")]});
    let (status, bytes) = post(&client(&fake), &request).await;
    assert_eq!(status, 200);
    let reply: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(reply["choices"][0]["message"]["content"], "A Short Title");
    assert_eq!(reply["choices"][0]["finish_reason"], "stop");
    assert_eq!(reply["usage"]["total_tokens"], 120);
    // No tools: none in the thread.
    assert_eq!(fake.sent("thread/start")[0]["dynamicTools"], json!([]));
    assert_eq!(fake.sent("turn/start")[0]["effort"], Value::Null);
}

#[tokio::test]
async fn an_effort_the_model_lacks_becomes_its_default() {
    let fake = Fake::new(vec![vec![vec![Act::Text("ok")]]]);
    let mut request = body(json!([user("hi")]));
    request["reasoning_effort"] = json!("minimal");
    post(&client(&fake), &request).await;
    assert_eq!(fake.sent("turn/start")[0]["effort"], "medium");
}

#[tokio::test]
async fn a_reply_the_chat_stops_reading_is_interrupted() {
    let fake = Fake::new(vec![vec![vec![
        Act::Text("a"),
        Act::Pause(300),
        Act::Text("b"),
    ]]]);
    let c = client(&fake);
    let request = Request::new(Method::POST, format!("{BASE}/v1/chat/completions"))
        .body(body(json!([user("hi")])).to_string().into_bytes());
    let mut response = c.request(request).await.unwrap();
    let first = response.chunk().await.unwrap().unwrap();
    assert!(String::from_utf8_lossy(&first).contains("\"a\""));
    drop(response);
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(fake.sent("turn/interrupt").len(), 1);
}

#[tokio::test]
async fn models_are_listed_with_their_window() {
    let fake = Fake::new(Vec::new());
    let response = client(&fake)
        .request(Request::new(Method::GET, format!("{BASE}/v1/models")))
        .await
        .unwrap();
    let list: Value = serde_json::from_slice(&response.bytes().await.unwrap()).unwrap();
    assert_eq!(list["data"][0]["id"], "gpt-test");
    assert_eq!(list["data"][0]["max_model_len"], 258400);
}

#[test]
fn the_account_read_names_a_chatgpt_sign_in() {
    let read = |v: serde_json::Value| SignedIn::from_account(&v);
    assert_eq!(
        read(
            serde_json::json!({"account": {"type": "chatgpt", "email": "me@x.com", "planType": "plus"}})
        ),
        Some(SignedIn {
            email: Some("me@x.com".into()),
            plan: Some("plus".into())
        })
    );
    assert_eq!(
        read(
            serde_json::json!({"account": {"type": "chatgpt", "email": null, "planType": "unknown"}})
        ),
        Some(SignedIn {
            email: None,
            plan: None
        })
    );
    assert_eq!(
        read(serde_json::json!({"account": {"type": "apiKey"}})),
        None
    );
    assert_eq!(read(serde_json::json!({"account": null})), None);
}
