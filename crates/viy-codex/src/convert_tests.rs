use pretty_assertions::assert_eq;
use serde_json::json;

use super::*;

#[test]
fn leading_system_messages_are_the_instructions() {
    let p = parse(&json!({"model": "m", "messages": [
        {"role": "system", "content": "one"},
        {"role": "system", "content": [{"type": "text", "text": "two"}]},
        {"role": "user", "content": "hi"},
        {"role": "system", "content": "later"},
    ]}))
    .unwrap();
    assert_eq!(p.instructions, "one\n\ntwo");
    assert_eq!(p.entries.len(), 2);
    assert_eq!(
        p.entries[1].items,
        vec![json!({"type": "message", "role": "developer",
            "content": [{"type": "input_text", "text": "later"}]})]
    );
    assert!(p.stream);
    assert!(p.tools.is_empty());
}

#[test]
fn the_key_is_the_instructions_and_the_tools() {
    let with = |system: &str, tools: serde_json::Value| {
        parse(&json!({"messages": [{"role": "system", "content": system}], "tools": tools}))
            .unwrap()
            .key
    };
    let tool =
        json!([{"type": "function", "function": {"name": "a", "parameters": {"type": "object"}}}]);
    assert_eq!(with("s", tool.clone()), with("s", tool.clone()));
    assert_ne!(with("s", tool.clone()), with("t", tool));
    assert_ne!(
        with("s", json!([])),
        with(
            "s",
            json!([{"type": "function", "function": {"name": "b"}}])
        )
    );
}

#[test]
fn a_notice_on_the_last_message_is_not_part_of_its_mark() {
    let mark = |content: serde_json::Value| {
        entry(&json!({"role": "user", "content": content}))
            .unwrap()
            .mark
    };
    assert_eq!(
        mark(json!(
            "question\n\n[viy: your last reply ended without an answer.]"
        )),
        mark(json!("question"))
    );
    assert_eq!(
        mark(json!([{"type": "text", "text": "q"}, {"type": "text", "text": "\n\n[viy: notice]"}])),
        mark(json!([{"type": "text", "text": "q"}]))
    );
    assert_ne!(mark(json!("question")), mark(json!("question!")));
    let tool = |content: &str| {
        entry(&json!({"role": "tool", "tool_call_id": "c", "content": content}))
            .unwrap()
            .mark
    };
    assert_eq!(tool("out\n\n[viy: budget]"), tool("out"));
    assert_ne!(tool("out"), tool("[elided]"));
}

#[test]
fn an_assistant_message_is_known_by_its_calls() {
    let e = entry(&json!({"role": "assistant", "content": "x", "tool_calls": [
        {"id": "c1", "function": {"name": "f", "arguments": "{\"a\":1}"}},
        {"id": "c2", "function": {"name": "g", "arguments": "{}"}}]}))
    .unwrap();
    assert_eq!(e.mark, Mark::Assistant(vec!["c1".into(), "c2".into()]));
    assert_eq!(e.items.len(), 3);
    assert_eq!(
        e.items[1],
        json!({"type": "function_call", "call_id": "c1", "name": "f", "arguments": "{\"a\":1}"})
    );
}

#[test]
fn a_tool_message_with_an_image_answers_with_both() {
    let e = entry(&json!({"role": "tool", "tool_call_id": "c", "content": [
        {"type": "text", "text": "see"},
        {"type": "image_url", "image_url": {"url": "data:image/png;base64,QQ"}}]}))
    .unwrap();
    assert_eq!(
        e.output,
        Some(json!({"contentItems": [
            {"type": "inputText", "text": "see"},
            {"type": "inputImage", "imageUrl": "data:image/png;base64,QQ"}], "success": true}))
    );
    assert_eq!(
        e.items[0]["output"],
        json!([{"type": "input_text", "text": "see"},
            {"type": "input_image", "image_url": "data:image/png;base64,QQ"}])
    );
}

#[test]
fn an_unknown_role_is_refused() {
    assert!(parse(&json!({"messages": [{"role": "function", "content": "x"}]})).is_err());
    assert!(parse(&json!({})).is_err());
}

#[test]
fn usage_reads_as_chat_completions() {
    assert_eq!(
        usage(
            &json!({"inputTokens": 10, "cachedInputTokens": 4, "outputTokens": 3,
            "reasoningOutputTokens": 1, "totalTokens": 13})
        ),
        json!({"prompt_tokens": 10, "completion_tokens": 3, "total_tokens": 13,
            "prompt_tokens_details": {"cached_tokens": 4},
            "completion_tokens_details": {"reasoning_tokens": 1}})
    );
}
