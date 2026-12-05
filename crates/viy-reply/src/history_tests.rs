use pretty_assertions::assert_eq;
use serde_json::json;

use super::*;

fn user(text: &str) -> Mark {
    Mark::of(&json!({"role": "user", "content": text})).unwrap()
}

fn tool(id: &str, text: &str) -> Mark {
    Mark::of(&json!({"role": "tool", "tool_call_id": id, "content": text})).unwrap()
}

#[test]
fn marks_know_a_message_without_the_one_request_notice() {
    assert_eq!(user("q"), user("q\n\n[viy: a notice]"));
    assert_ne!(user("q"), user("r"));
    let parts = |extra: Option<&str>| {
        let mut content = vec![json!({"type": "text", "text": "q"})];
        if let Some(t) = extra {
            content.push(json!({"type": "text", "text": t}));
        }
        Mark::of(&json!({"role": "user", "content": content})).unwrap()
    };
    assert_eq!(parts(None), parts(Some("\n\n[viy: notice]")));
    assert_eq!(
        Mark::of(&json!({"role": "assistant", "content": "x",
            "tool_calls": [{"id": "c1"}, {"id": "c2"}]}))
        .unwrap(),
        Mark::Assistant(vec!["c1".into(), "c2".into()])
    );
    assert!(Mark::of(&json!({"role": "robot"})).is_err());
}

#[test]
fn a_history_continues_what_is_held_and_then_more() {
    let held = [user("a"), Mark::Assistant(vec![])];
    let next = [user("a"), Mark::Assistant(vec![]), user("b")];
    assert!(continues(&held, &next, &[]));
    // Nothing new, or a different past, is another history.
    assert!(!continues(&held, &held, &[]));
    assert!(!continues(
        &held,
        &[user("x"), Mark::Assistant(vec![]), user("b")],
        &[]
    ));
}

#[test]
fn a_history_waiting_on_tools_takes_exactly_their_results() {
    let held = [user("a"), Mark::Assistant(vec!["c1".into(), "c2".into()])];
    let with = |rest: &[Mark]| {
        let mut all = held.to_vec();
        all.extend_from_slice(rest);
        all
    };
    let waiting = ["c1".to_string(), "c2".to_string()];
    assert!(continues(
        &held,
        &with(&[tool("c2", "2"), tool("c1", "1")]),
        &waiting
    ));
    assert!(!continues(&held, &with(&[tool("c1", "1")]), &waiting));
    assert!(!continues(
        &held,
        &with(&[tool("c1", "1"), tool("c1", "1")]),
        &waiting
    ));
    assert!(!continues(
        &held,
        &with(&[tool("c1", "1"), tool("c2", "2"), user("b")]),
        &waiting
    ));
}

#[test]
fn text_of_joins_text_parts() {
    assert_eq!(text_of(&json!("a")), "a");
    assert_eq!(
        text_of(
            &json!([{"type": "text", "text": "a"}, {"type": "image_url"},
            {"type": "text", "text": "b"}])
        ),
        "ab"
    );
    assert_eq!(text_of(&json!(null)), "");
}
