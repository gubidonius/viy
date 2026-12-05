use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;
use tokio::sync::mpsc;

use super::*;

fn call(id: &str) -> Out {
    Out::Call(Call {
        id: id.into(),
        name: "run".into(),
        arguments: r#"{"a":1}"#.into(),
    })
}

async fn sent(outs: Vec<Out>, stream: bool) -> (u16, String) {
    let (tx, rx) = mpsc::channel(16);
    for out in outs {
        tx.send(out).await.unwrap();
    }
    drop(tx);
    let response = respond(rx, stream, "gone").await.unwrap();
    let status = response.status;
    let bytes = response.bytes().await.unwrap_or_default();
    (status, String::from_utf8(bytes).unwrap())
}

fn chunks(sse: &str) -> Vec<Value> {
    sse.split("\n\n")
        .filter_map(|e| e.strip_prefix("data: "))
        .filter(|d| *d != "[DONE]")
        .map(|d| serde_json::from_str(d).unwrap())
        .collect()
}

#[tokio::test]
async fn a_streamed_reply_is_chat_completions_sse() {
    let usage = json!({"prompt_tokens": 3});
    let (status, sse) = sent(
        vec![
            Out::Alive,
            Out::Reasoning("hm".into()),
            Out::Text("hi".into()),
            call("c1"),
            call("c2"),
            Out::Done {
                finish: "tool_calls",
                usage: Some(usage.clone()),
            },
        ],
        true,
    )
    .await;
    assert_eq!(status, 200);
    assert!(sse.ends_with("data: [DONE]\n\n"));
    let deltas: Vec<Value> = chunks(&sse)
        .iter()
        .map(|c| c["choices"][0]["delta"].clone())
        .collect();
    assert_eq!(deltas[0], json!({"reasoning_content": "hm"}));
    assert_eq!(deltas[1], json!({"content": "hi"}));
    assert_eq!(deltas[2]["tool_calls"][0]["index"], 0);
    assert_eq!(deltas[3]["tool_calls"][0]["index"], 1);
    assert_eq!(deltas[3]["tool_calls"][0]["id"], "c2");
    let all = chunks(&sse);
    assert_eq!(all[4]["choices"][0]["finish_reason"], "tool_calls");
    assert_eq!(all[5]["usage"], usage);
}

#[tokio::test]
async fn a_whole_reply_is_one_completion() {
    let (status, body) = sent(
        vec![
            Out::Alive,
            Out::Text("a".into()),
            Out::Text("b".into()),
            call("c1"),
            Out::Done {
                finish: "tool_calls",
                usage: None,
            },
        ],
        false,
    )
    .await;
    assert_eq!(status, 200);
    let body: Value = serde_json::from_str(&body).unwrap();
    let message = &body["choices"][0]["message"];
    assert_eq!(message["content"], "ab");
    assert_eq!(
        message["tool_calls"][0]["function"]["arguments"],
        r#"{"a":1}"#
    );
    assert_eq!(body["choices"][0]["finish_reason"], "tool_calls");
}

#[tokio::test]
async fn a_failure_before_the_reply_is_its_status() {
    assert_eq!(
        sent(vec![Out::Fail(Failure::new(429, "slow down"))], true).await,
        (429, "slow down".into())
    );
    assert_eq!(
        sent(vec![Out::Text("a".into())], false).await,
        (502, "the reply ended before it was complete".into())
    );
    let (tx, rx) = mpsc::channel(1);
    drop(tx);
    let failed = respond(rx, true, "gone").await.unwrap();
    assert_eq!(failed.status, 502);
    // No connection at all is a connect error, as from a pod.
    assert!(matches!(
        Failure::new(0, "no program").response(),
        Err(HttpError::Connect(m)) if m == "no program"
    ));
}

#[tokio::test]
async fn a_stream_cut_off_mid_reply_fails_with_the_routes_words() {
    let (tx, rx) = mpsc::channel(4);
    tx.send(Out::Text("a".into())).await.unwrap();
    drop(tx);
    let mut response = respond(rx, true, "the program stopped mid-reply")
        .await
        .unwrap();
    assert!(response.chunk().await.unwrap().is_some());
    assert!(matches!(
        response.chunk().await,
        Err(HttpError::Network(m)) if m == "the program stopped mid-reply"
    ));
}

#[tokio::test(start_paused = true)]
async fn a_quiet_stream_keeps_the_connection_alive() {
    let (tx, rx) = mpsc::channel(4);
    tx.send(Out::Alive).await.unwrap();
    let mut response = respond(rx, true, "gone").await.unwrap();
    assert_eq!(
        response.chunk().await.unwrap(),
        Some(b": keepalive\n\n".to_vec())
    );
    drop(tx);
}
