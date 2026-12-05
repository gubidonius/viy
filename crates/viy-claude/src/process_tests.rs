use pretty_assertions::assert_eq;
use serde_json::json;
use tokio::io::AsyncBufReadExt as _;
use tokio::io::AsyncWriteExt as _;
use tokio::io::BufReader;
use tokio::net::UnixStream;
use viy_testkit::scratch::ScratchDir;

use super::*;

struct Rig {
    proc: Proc,
    /// The relay's end of the MCP socket.
    mcp: tokio::io::Lines<BufReader<tokio::net::unix::OwnedReadHalf>>,
    mcp_out: tokio::net::unix::OwnedWriteHalf,
    /// Claude Code's stdout, written by the test.
    stdout: tokio::io::DuplexStream,
    _scratch: ScratchDir,
}

async fn rig() -> Rig {
    let scratch = ScratchDir::new("claude-proc").unwrap();
    let dir = scratch.path().join("p");
    std::fs::create_dir_all(&dir).unwrap();
    let socket = dir.join("mcp.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let (stdin, _fake_in) = tokio::io::duplex(1 << 16);
    let (stdout, fake_out) = tokio::io::duplex(1 << 16);
    let tools = vec![json!({"name": "run_shell", "inputSchema": {"type": "object"}})];
    let proc = Proc::new(
        Pipes {
            stdin: Box::new(stdin),
            stdout: Box::new(fake_out),
            stderr: None,
            child: None,
        },
        listener,
        tools,
        dir,
    );
    let (read, mcp_out) = UnixStream::connect(&socket).await.unwrap().into_split();
    Rig {
        proc,
        mcp: BufReader::new(read).lines(),
        mcp_out,
        stdout,
        _scratch: scratch,
    }
}

impl Rig {
    async fn ask(&mut self, id: i64, method: &str, params: Value) {
        let line = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        self.mcp_out
            .write_all(format!("{line}\n").as_bytes())
            .await
            .unwrap();
    }

    async fn answer(&mut self) -> Value {
        serde_json::from_str(&self.mcp.next_line().await.unwrap().unwrap()).unwrap()
    }

    async fn call(&mut self, id: i64, use_id: Option<&str>) {
        let mut params = json!({"name": "run_shell", "arguments": {}});
        if let Some(u) = use_id {
            params["_meta"] = json!({"claudecode/toolUseId": u});
        }
        self.ask(id, "tools/call", params).await;
    }
}

#[tokio::test]
async fn the_relay_lists_the_chats_tools_and_holds_each_call_for_its_result() {
    let mut r = rig().await;
    r.ask(1, "initialize", json!({"protocolVersion": "2025-11-25"}))
        .await;
    let init = r.answer().await;
    assert_eq!(init["result"]["protocolVersion"], "2025-11-25");
    assert_eq!(init["result"]["serverInfo"]["name"], "local");
    r.ask(2, "tools/list", json!({})).await;
    assert_eq!(r.answer().await["result"]["tools"][0]["name"], "run_shell");
    // Nobody else gets in.
    assert!(!r.proc.dir.join("mcp.sock").exists());
    // A call waits for the chat's result...
    r.call(3, Some("toolu_1")).await;
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    r.proc
        .calls
        .lock()
        .unwrap()
        .answer("toolu_1", text_result("one", false));
    assert_eq!(
        r.answer().await,
        json!({"jsonrpc": "2.0", "id": 3, "result": text_result("one", false)})
    );
    // ...and a result that came first waits for its call.
    r.proc
        .calls
        .lock()
        .unwrap()
        .answer("toolu_2", text_result("two", false));
    r.call(4, Some("toolu_2")).await;
    assert_eq!(r.answer().await["result"], text_result("two", false));
    // With the tools off, a call is answered at once.
    r.proc.calls.lock().unwrap().tools_off = true;
    r.call(5, Some("toolu_3")).await;
    assert_eq!(r.answer().await["result"], text_result(TOOLS_OFF, true));
    r.ask(6, "resources/list", json!({})).await;
    assert_eq!(r.answer().await["error"]["code"], -32601);
}

#[tokio::test]
async fn a_call_that_is_not_the_models_stops_the_turn() {
    let mut r = rig().await;
    r.call(1, None).await;
    assert!(r.answer().await["error"].is_object());
    assert_eq!(
        r.proc.events.recv().await,
        Some(Event::Relay(
            "Claude Code called run_shell on its own, not for one of the model's calls".into()
        ))
    );
}

#[tokio::test]
async fn stdout_is_read_line_by_line_until_it_ends() {
    let mut r = rig().await;
    r.stdout
        .write_all(b"{\"type\":\"system\"}\nnot json\n{\"type\":\"result\"}\n")
        .await
        .unwrap();
    drop(r.stdout);
    let mut got = Vec::new();
    while let Some(e) = r.proc.events.recv().await {
        let end = matches!(e, Event::Closed(_));
        got.push(e);
        if end {
            break;
        }
    }
    assert_eq!(
        got,
        [
            Event::Line(json!({"type": "system"})),
            Event::Line(json!({"type": "result"})),
            Event::Closed("Claude Code stopped".into()),
        ]
    );
    assert_eq!(r.proc.closed().as_deref(), Some("Claude Code stopped"));
    let dir = r.proc.dir.clone();
    drop(r.proc);
    assert!(!dir.exists(), "its folder goes with it");
}
