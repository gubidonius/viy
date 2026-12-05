use pretty_assertions::assert_eq;
use serde_json::json;

use super::*;

fn parsed(messages: Value) -> Parsed {
    parse(&json!({"model": "opus", "messages": messages})).unwrap()
}

#[test]
fn the_leading_system_messages_are_the_system_prompt() {
    let p = parsed(json!([
        {"role": "system", "content": "one"},
        {"role": "system", "content": [{"type": "text", "text": "two"}]},
        {"role": "user", "content": "hi"},
        {"role": "system", "content": "later"},
    ]));
    assert_eq!(p.system, "one\n\ntwo");
    assert_eq!(p.entries.len(), 2);
    // A later system message is the user's text, Claude having no other.
    assert_eq!(p.entries[1].role, Role::User);
    assert_eq!(
        p.entries[1].content,
        [json!({"type": "text", "text": "later"})]
    );
    assert!(p.stream);
}

#[test]
fn the_key_is_the_start_a_process_needs() {
    let key = |model: &str, effort: Option<&str>, system: &str| {
        let mut body = json!({"model": model,
            "messages": [{"role": "system", "content": system}]});
        if let Some(e) = effort {
            body["reasoning_effort"] = json!(e);
        }
        parse(&body).unwrap().key
    };
    assert_eq!(key("opus", None, "s"), key("opus", None, "s"));
    assert_ne!(key("opus", None, "s"), key("sonnet", None, "s"));
    assert_ne!(key("opus", None, "s"), key("opus", Some("max"), "s"));
    assert_ne!(key("opus", None, "s"), key("opus", None, "t"));
}

#[test]
fn messages_become_claudes_blocks() {
    let p = parsed(json!([
        {"role": "user", "content": [
            {"type": "text", "text": "see"},
            {"type": "image_url", "image_url": {"url": "data:image/png;base64,QUJD"}},
            {"type": "text", "text": ""},
        ]},
        {"role": "assistant", "content": "", "tool_calls": [
            {"id": "c1", "function": {"name": "read", "arguments": "{\"path\":\"a\"}"}},
            {"id": "c2", "function": {"name": "read", "arguments": "not json"}},
        ]},
        {"role": "tool", "tool_call_id": "c1", "content": "A"},
        {"role": "tool", "tool_call_id": "c2", "content": [
            {"type": "text", "text": "B"},
            {"type": "image_url", "image_url": {"url": "https://x/y.png"}},
        ]},
    ]));
    assert_eq!(
        p.entries[0].content,
        [
            json!({"type": "text", "text": "see"}),
            json!({"type": "image", "source": {"type": "base64", "media_type": "image/png",
                "data": "QUJD"}}),
        ]
    );
    assert_eq!(
        p.entries[1].content,
        [
            json!({"type": "tool_use", "id": "c1", "name": "mcp__local__read",
                "input": {"path": "a"}}),
            json!({"type": "tool_use", "id": "c2", "name": "mcp__local__read", "input": {}}),
        ]
    );
    assert_eq!(
        p.entries[1].mark,
        Mark::Assistant(vec!["c1".into(), "c2".into()])
    );
    assert_eq!(
        p.entries[2].content,
        [json!({"type": "tool_result", "tool_use_id": "c1", "content": "A"})]
    );
    // Both results are one user message, as the Messages API needs.
    let merged = messages(&p.entries);
    assert_eq!(merged.len(), 3);
    assert_eq!(merged[2].1.len(), 2);
    assert_eq!(
        mcp_result(&p.entries[3]),
        json!({"content": [{"type": "text", "text": "B"},
            {"type": "text", "text": "[image: https://x/y.png]"}], "isError": false})
    );
    assert_eq!(
        mcp_result(&p.entries[2]),
        json!({"content": [{"type": "text", "text": "A"}], "isError": false})
    );
}

#[test]
fn a_process_is_seeded_up_to_the_last_reply() {
    let p = parsed(json!([
        {"role": "user", "content": "q1"},
        {"role": "assistant", "content": "a1"},
        {"role": "user", "content": "q2"},
        {"role": "user", "content": "q2 again"},
    ]));
    assert_eq!(seeded(&p.entries), 2);
    assert_eq!(seeded(&p.entries[..1]), 0);
    // A reply's tool results go with it.
    let with_results = parsed(json!([
        {"role": "user", "content": "q1"},
        {"role": "assistant", "content": "", "tool_calls": [{"id": "c1",
            "function": {"name": "read", "arguments": "{}"}}]},
        {"role": "tool", "tool_call_id": "c1", "content": "A"},
        {"role": "user", "content": "q2"},
    ]));
    assert_eq!(seeded(&with_results.entries), 3);
    let rows: Vec<Value> = seed(
        &p.entries[..2],
        "s-1",
        "/w",
        "opus",
        "2026-12-05T00:00:00.000Z",
    )
    .lines()
    .map(|l| serde_json::from_str(l).unwrap())
    .collect();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["type"], "user");
    assert_eq!(rows[0]["parentUuid"], Value::Null);
    assert_eq!(rows[0]["sessionId"], "s-1");
    assert_eq!(rows[0]["cwd"], "/w");
    assert_eq!(rows[1]["parentUuid"], rows[0]["uuid"]);
    assert_eq!(rows[1]["message"]["role"], "assistant");
    assert_eq!(rows[1]["message"]["stop_reason"], "end_turn");
    assert_eq!(rows[1]["message"]["model"], "opus");
    // An empty reply is left out rather than sent empty.
    let p = parsed(json!([
        {"role": "user", "content": "q1"},
        {"role": "assistant", "content": ""},
        {"role": "user", "content": "q2"},
    ]));
    assert_eq!(messages(&p.entries).len(), 1);
}

#[test]
fn tool_names_carry_the_relays_prefix() {
    assert_eq!(tool_name("run_shell"), "mcp__local__run_shell");
    assert_eq!(chat_tool("mcp__local__run_shell"), Some("run_shell"));
    assert_eq!(chat_tool("mcp__other__run_shell"), None);
    assert_eq!(chat_tool("Bash"), None);
}

#[test]
fn ids_are_version_4_uuids() {
    let id = uuid(u64::MAX, u64::MAX);
    assert_eq!(id.len(), 36);
    assert_eq!(&id[14..15], "4");
    assert!("89ab".contains(&id[19..20]));
    assert_ne!(uuid(1, 2), uuid(2, 1));
}

#[test]
fn usage_counts_cache_reads_as_prompt() {
    assert_eq!(
        usage(
            &json!({"input_tokens": 3, "cache_creation_input_tokens": 7,
                "cache_read_input_tokens": 90}),
            &json!({"output_tokens": 5})
        ),
        json!({"prompt_tokens": 100, "completion_tokens": 5, "total_tokens": 105,
            "prompt_tokens_details": {"cached_tokens": 90}})
    );
}
