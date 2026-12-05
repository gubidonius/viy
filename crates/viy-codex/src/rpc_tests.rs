use pretty_assertions::assert_eq;
use tokio::io::AsyncBufReadExt as _;
use tokio::io::AsyncWriteExt as _;

use super::*;

/// A connection and the server's end of it.
fn pair() -> (
    Rpc,
    tokio::io::Lines<BufReader<tokio::io::ReadHalf<tokio::io::DuplexStream>>>,
    tokio::io::WriteHalf<tokio::io::DuplexStream>,
) {
    let (client, server) = tokio::io::duplex(1 << 16);
    let (read, write) = tokio::io::split(client);
    let rpc = Rpc::new(read, write, None, Arc::default());
    let (sread, swrite) = tokio::io::split(server);
    (rpc, BufReader::new(sread).lines(), swrite)
}

async fn say(w: &mut tokio::io::WriteHalf<tokio::io::DuplexStream>, v: Value) {
    w.write_all(format!("{v}\n").as_bytes()).await.unwrap();
}

#[tokio::test]
async fn a_request_gets_its_answer_and_errors_are_errors() {
    let (rpc, mut lines, mut w) = pair();
    let server = tokio::spawn(async move {
        let first: Value =
            serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        assert_eq!(first["method"], "initialize");
        assert!(first.get("jsonrpc").is_none());
        say(&mut w, json!({"id": first["id"], "result": {"ok": 1}})).await;
        let second: Value =
            serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        say(
            &mut w,
            json!({"id": second["id"], "error": {"code": -32600, "message": "no such thread"}}),
        )
        .await;
        (lines, w)
    });
    assert_eq!(
        rpc.request("initialize", json!({})).await,
        Ok(json!({"ok": 1}))
    );
    assert_eq!(
        rpc.request("turn/start", json!({})).await,
        Err(RpcError::Server {
            code: -32600,
            message: "no such thread".into()
        })
    );
    let _keep = server.await.unwrap();
}

#[tokio::test]
async fn events_go_to_their_thread_and_requests_nobody_takes_are_refused() {
    let (rpc, mut lines, mut w) = pair();
    let mut t1 = rpc.subscribe("t1");
    say(
        &mut w,
        json!({"method": "item/agentMessage/delta", "params": {"threadId": "t1", "delta": "hi"}}),
    )
    .await;
    say(
        &mut w,
        json!({"method": "account/rateLimits/updated", "params": {}}),
    )
    .await;
    say(
        &mut w,
        json!({"id": 7, "method": "item/fileChange/requestApproval", "params": {"threadId": "t9"}}),
    )
    .await;
    assert_eq!(
        t1.recv().await,
        Some(Incoming::Notification {
            method: "item/agentMessage/delta".into(),
            params: json!({"threadId": "t1", "delta": "hi"}),
        })
    );
    let refused: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
    assert_eq!(refused["id"], 7);
    assert_eq!(refused["error"]["code"], -32601);
}

#[tokio::test]
async fn when_the_server_goes_everything_waiting_hears_it() {
    let (rpc, lines, w) = pair();
    let mut t1 = rpc.subscribe("t1");
    drop((lines, w));
    assert!(matches!(
        rpc.request("thread/start", json!({})).await,
        Err(RpcError::Closed(_))
    ));
    assert_eq!(t1.recv().await, None);
    assert!(rpc.closed().is_some());
}

#[test]
fn stderr_keeps_the_last_lines_without_colour() {
    let s = Stderr::default();
    for i in 0..6 {
        s.push(&format!("\u{1b}[31mERROR\u{1b}[0m line {i}"));
    }
    assert_eq!(
        s.tail(),
        "ERROR line 2 | ERROR line 3 | ERROR line 4 | ERROR line 5"
    );
}
