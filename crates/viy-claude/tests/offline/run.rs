use std::path::PathBuf;

use serde_json::Value;
use serde_json::json;
use viy_claude::Home;
use viy_claude::Relay;
use viy_claude::Run;
use viy_claude::Subscription;
use viy_http::HttpClient as _;
use viy_http::Method;
use viy_http::Request;

fn var(name: &str) -> PathBuf {
    std::env::var_os(name)
        .map(PathBuf::from)
        .unwrap_or_else(|| panic!("{name} is not set"))
}

fn tools() -> Value {
    json!([{"type": "function", "function": {"name": "run_shell",
        "description": "Runs a shell command.",
        "parameters": {"type": "object", "properties": {"command": {"type": "string"}},
            "required": ["command"]}}}])
}

fn body(messages: &[Value], effort: &str) -> Value {
    let mut all = vec![json!({"role": "system", "content": "SYSTEM PROMPT OF THE CHAT"})];
    all.extend(messages.iter().cloned());
    json!({"model": "opus", "reasoning_effort": effort, "stream": true,
        "messages": all, "tools": tools()})
}

async fn post(sub: &Subscription, body: &Value) -> (u16, String) {
    let request = Request::new(
        Method::POST,
        format!("{}/v1/chat/completions", viy_claude::BASE),
    )
    .body(serde_json::to_vec(body).unwrap());
    let mut response = sub.request(request).await.unwrap();
    let status = response.status;
    let mut text = Vec::new();
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) => text.extend(chunk),
            Ok(None) => break,
            Err(e) => {
                text.extend(format!("ERROR: {e}").into_bytes());
                break;
            }
        }
    }
    (status, String::from_utf8_lossy(&text).into_owned())
}

/// The streamed reply's text, calls and finish.
fn read(sse: &str) -> (String, Vec<Value>, String) {
    let mut text = String::new();
    let mut calls = Vec::new();
    let mut finish = String::new();
    for data in sse.split("\n\n").filter_map(|e| e.strip_prefix("data: ")) {
        let Ok(chunk) = serde_json::from_str::<Value>(data) else {
            continue;
        };
        let choice = &chunk["choices"][0];
        text.push_str(choice["delta"]["content"].as_str().unwrap_or_default());
        calls.extend(
            choice["delta"]["tool_calls"]
                .as_array()
                .cloned()
                .unwrap_or_default(),
        );
        if let Some(f) = choice["finish_reason"].as_str() {
            finish = f.to_string();
        }
    }
    (text, calls, finish)
}

fn call_message(id: &str) -> Value {
    json!({"role": "assistant", "content": "", "tool_calls": [{"id": id, "type": "function",
        "function": {"name": "run_shell", "arguments": "{\"command\":\"ls\"}"}}]})
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "starts the installed Claude Code; run by hand offline (module docs)"]
async fn offline_run_of_the_installed_claude_code() {
    let sub = Subscription::new(
        Home::new(var("CLAUDE_OFFLINE_HOME"), var("CLAUDE_OFFLINE_BIN")),
        Run::new(var("CLAUDE_OFFLINE_RUN")),
        Relay {
            program: var("CLAUDE_OFFLINE_RELAY"),
            args: vec!["relay".into()],
        },
        "offline",
    );
    // 1. A tool round: the call comes to the chat.
    let mut history = vec![json!({"role": "user", "content": "RUN TOOL please"})];
    let (status, sse) = post(&sub, &body(&history, "high")).await;
    let (text, calls, finish) = read(&sse);
    println!("1 tool round: {status} {finish} calls={calls:?} text={text:?}");
    assert_eq!((status, finish.as_str()), (200, "tool_calls"), "{sse}");
    let id = calls[0]["id"].as_str().unwrap().to_string();
    assert_eq!(calls[0]["function"]["name"], "run_shell");
    // 2. Its result goes back to the same turn, after Claude Code has sent
    // a heartbeat for the held call (every 30 s, kb f236).
    tokio::time::sleep(std::time::Duration::from_secs(33)).await;
    history.push(call_message(&id));
    history.push(json!({"role": "tool", "tool_call_id": id, "content": "a.txt b.txt"}));
    let (status, sse) = post(&sub, &body(&history, "high")).await;
    let (text, _, finish) = read(&sse);
    println!("2 result: {status} {finish} text={text:?}");
    assert_eq!(text, "SAW a.txt b.txt", "{sse}");
    // 3. The next message goes on stdin of the same process.
    history.push(json!({"role": "assistant", "content": text}));
    history.push(json!({"role": "user", "content": "and then?"}));
    let (status, sse) = post(&sub, &body(&history, "high")).await;
    let (text, _, finish) = read(&sse);
    println!("3 next message: {status} {finish} text={text:?}");
    assert_eq!(text, "ECHO and then?", "{sse}");
    // 4. A diverged history: a new process seeded with it.
    let diverged = vec![
        json!({"role": "user", "content": "EARLIER QUESTION"}),
        call_message("toolu_seeded01"),
        json!({"role": "tool", "tool_call_id": "toolu_seeded01", "content": "SEEDED a.txt"}),
        json!({"role": "assistant", "content": "EARLIER ANSWER"}),
        json!({"role": "user", "content": "NEW QUESTION after seed"}),
    ];
    let (status, sse) = post(&sub, &body(&diverged, "medium")).await;
    let (text, _, finish) = read(&sse);
    println!("4 seeded: {status} {finish} text={text:?}");
    assert_eq!(text, "ECHO NEW QUESTION after seed", "{sse}");
    // 5. Tool results whose process is gone: seeded with their call, and
    // the next message on stdin; alone, they cannot start a process.
    let mut on_results = vec![
        json!({"role": "user", "content": "RUN TOOL first"}),
        call_message("toolu_pending01"),
        json!({"role": "tool", "tool_call_id": "toolu_pending01", "content": "PENDING out"}),
    ];
    let (status, sse) = post(&sub, &body(&on_results, "low")).await;
    println!("5a starts on results alone: {status} {sse}");
    assert_eq!(status, 502, "{sse}");
    on_results.push(json!({"role": "user", "content": "what did it say?"}));
    let (status, sse) = post(&sub, &body(&on_results, "low")).await;
    let (text, _, finish) = read(&sse);
    println!("5b results then a message: {status} {finish} text={text:?}");
    assert_eq!(text, "ECHO what did it say?", "{sse}");
    // 6. A title: no tools, not streamed.
    let title = json!({"model": "haiku", "stream": false, "messages": [
        {"role": "system", "content": "Name this chat in a few words."},
        {"role": "user", "content": "a chat about files"}]});
    let request = Request::new(
        Method::POST,
        format!("{}/v1/chat/completions", viy_claude::BASE),
    )
    .body(serde_json::to_vec(&title).unwrap());
    let response = sub.request(request).await.unwrap();
    let status = response.status;
    let whole: Value = serde_json::from_slice(&response.bytes().await.unwrap()).unwrap();
    println!(
        "6 title: {status} {}",
        whole["choices"][0]["message"]["content"]
    );
    assert_eq!(
        whole["choices"][0]["message"]["content"],
        "ECHO a chat about files"
    );
}
