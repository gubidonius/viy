//! rpctl's ReasoningTests, BrokenToolArgsTests and TitleTests on the
//! request bodies, and the message helpers.

use pretty_assertions::assert_eq;

use super::*;

fn settings(over: &[(&str, &str)]) -> Settings {
    let mut cfg = Config::defaults();
    for (key, value) in over {
        cfg.set(key, value);
    }
    let is_vllm = cfg.get("BACKEND") != Some("openai");
    Settings::from_config(&cfg, "m".into(), is_vllm).unwrap()
}

fn specs() -> Vec<Value> {
    vec![viy_tools::web::search_tool(), viy_tools::web::fetch_tool()]
}

#[test]
fn vllm_payload_carries_sampling_and_effort() {
    let body = settings(&[]).payload(
        &[json!({"role": "user", "content": "hi"})],
        &[],
        Tools::Auto,
        true,
    );
    assert_eq!(
        (&body["temperature"], &body["top_p"], &body["top_k"]),
        (&json!(1.0), &json!(0.95), &json!(20))
    );
    assert_eq!(
        body["chat_template_kwargs"],
        json!({"reasoning_effort": "medium", "preserve_thinking": false})
    );
    let low = settings(&[("REASONING_EFFORT", "low")]).payload(&[], &[], Tools::Auto, true);
    assert_eq!(low["chat_template_kwargs"]["reasoning_effort"], "low");
    assert_eq!(body["max_tokens"], 16384);
    assert_eq!(body["stream_options"], json!({"include_usage": true}));
}

#[test]
fn the_chatgpt_route_gets_the_effort_as_a_field() {
    // kb d204: OpenAI's name for it; a title or a reply without the trace
    // thinks little.
    let mut s = settings(&[("REASONING_EFFORT", "xhigh")]);
    s.is_vllm = false;
    s.effort_field = true;
    let body = s.payload(&[], &[], Tools::Auto, true);
    assert_eq!(body["reasoning_effort"], "xhigh");
    assert!(body.get("chat_template_kwargs").is_none());
    assert_eq!(
        s.payload(&[], &[], Tools::Auto, false)["reasoning_effort"],
        "low"
    );
    let title = s.title_body(&json!({"role": "user", "content": "q"}), "a");
    assert_eq!(title["reasoning_effort"], "low");
    // Room to think first (kb d210).
    assert_eq!(title["max_tokens"], 2048);
    // abliteration.ai's models think at `low` too: its route sends `none`.
    s.least_effort = "none";
    assert_eq!(
        s.payload(&[], &[], Tools::Auto, false)["reasoning_effort"],
        "none"
    );
    assert_eq!(
        s.title_body(&json!({"role": "user", "content": "q"}), "a")["reasoning_effort"],
        "none"
    );
    assert!(
        settings(&[])
            .payload(&[], &[], Tools::Auto, true)
            .get("reasoning_effort")
            .is_none()
    );
}

/// abliteration.ai's schema refuses any field it does not name, in the
/// body and in each message (kb f224): a request on that route carries
/// only these, whatever the history holds.
#[test]
fn an_abliteration_request_carries_only_fields_its_schema_takes() {
    const BODY: [&str; 10] = [
        "model",
        "messages",
        "stream",
        "temperature",
        "top_p",
        "max_tokens",
        "stream_options",
        "reasoning_effort",
        "tools",
        "tool_choice",
    ];
    const MESSAGE: [&str; 7] = [
        "role",
        "content",
        "reasoning",
        "reasoning_content",
        "name",
        "tool_call_id",
        "tool_calls",
    ];
    let mut s = settings(&[]);
    s.is_vllm = false;
    s.effort_field = true;
    let history = [
        json!({"role": "system", "content": "sys"}),
        json!({"role": "user", "content": [
            {"type": "text", "text": "look"},
            {"type": "image_url", "image_url": {"url": "data:image/png;base64,AA=="}}]}),
        json!({"role": "assistant", "content": "", "reasoning": "hm", "thought": true,
               "tool_calls": [{"id": "c1", "type": "function",
                               "function": {"name": "run_shell", "arguments": "{\"cmd\":"}}]}),
        json!({"role": "tool", "tool_call_id": "c1", "content": "out"}),
        json!({"role": "assistant", "content": "done", "thought": true}),
    ];
    let keys = |v: &Value| -> Vec<String> { v.as_object().unwrap().keys().cloned().collect() };
    for think in [true, false] {
        let body = s.payload(&history, &specs(), Tools::Auto, think);
        for key in keys(&body) {
            assert!(BODY.contains(&key.as_str()), "body field {key}");
        }
        for m in body["messages"].as_array().unwrap() {
            for key in keys(m) {
                assert!(MESSAGE.contains(&key.as_str()), "message field {key}");
            }
        }
    }
    let title = s.title_body(&history[1], "a reply");
    for key in keys(&title) {
        assert!(BODY.contains(&key.as_str()), "title field {key}");
    }
}

#[test]
fn hosted_api_gets_no_vllm_fields() {
    let body = settings(&[("BACKEND", "openai")]).payload(&[], &[], Tools::Auto, true);
    assert!(body.get("top_k").is_none());
    assert!(body.get("chat_template_kwargs").is_none());
}

#[test]
fn thinking_off_changes_only_the_template_kwargs() {
    let s = settings(&[]);
    let on = s.payload(&[], &specs(), Tools::None, true);
    let off = s.payload(&[], &specs(), Tools::None, false);
    assert_eq!(
        off["chat_template_kwargs"],
        json!({"enable_thinking": false, "preserve_thinking": false})
    );
    let without = |mut b: Value| {
        b.as_object_mut().unwrap().remove("chat_template_kwargs");
        b
    };
    assert_eq!(without(on), without(off));
}

#[test]
fn a_bad_number_in_the_config_is_an_error() {
    let mut cfg = Config::defaults();
    cfg.set("MAX_TOKENS", "lots");
    assert_eq!(
        Settings::from_config(&cfg, "m".into(), true),
        Err("MAX_TOKENS=\"lots\" is not a number".into())
    );
}

const CUT: &str = r##"{"path": "a.py", "content": "#!/usr/bin/env python3\nimport"##;

#[test]
fn payload_repairs_a_saved_chat_without_touching_it() {
    let bad = json!({"role": "assistant", "content": null, "tool_calls": [
        {"id": "c1", "type": "function", "function": {"name": "write_file", "arguments": CUT}},
        {"id": "c2", "type": "function", "function": {"name": "read_file", "arguments": "{\"path\": \"b\"}"}},
    ]});
    let history = vec![
        json!({"role": "user", "content": "go"}),
        bad.clone(),
        json!({"role": "tool", "tool_call_id": "c1", "content": "{}"}),
    ];
    let body = settings(&[]).payload(&history, &[], Tools::Auto, true);
    let sent = body["messages"].as_array().unwrap();
    for m in sent {
        for tc in m["tool_calls"].as_array().into_iter().flatten() {
            assert!(args_ok(&tc["function"]["arguments"]));
        }
    }
    assert_eq!(sent[1]["tool_calls"][0]["function"]["arguments"], "{}");
    assert_eq!(
        sent[1]["tool_calls"][1]["function"]["arguments"],
        "{\"path\": \"b\"}"
    );
    assert_eq!(history[1], bad);
    let good = vec![json!({"role": "user", "content": "hi"})];
    assert_eq!(
        settings(&[]).payload(&good, &[], Tools::Auto, true)["messages"],
        json!(good)
    );
}

#[test]
fn payload_tool_modes() {
    let s = settings(&[]);
    assert_eq!(
        s.payload(&[], &specs(), Tools::Auto, true)["tool_choice"],
        "auto"
    );
    let none = s.payload(&[], &specs(), Tools::None, true);
    assert_eq!(none["tool_choice"], "none");
    assert_eq!(
        none["tools"],
        s.payload(&[], &specs(), Tools::Auto, true)["tools"]
    );
    let omit = s.payload(&[], &specs(), Tools::Omit, true);
    assert!(omit.get("tools").is_none() && omit.get("tool_choice").is_none());
    // No tools offered: neither key, whatever the mode.
    assert!(
        s.payload(&[], &[], Tools::Auto, true)
            .get("tool_choice")
            .is_none()
    );
}

#[test]
fn the_server_never_sees_thought_marks() {
    let history = vec![
        json!({"role": "user", "content": "q"}),
        json!({"role": "assistant", "content": "a", "thought": true}),
    ];
    let body = settings(&[]).payload(&history, &[], Tools::Auto, true);
    assert_eq!(
        body["messages"][1],
        json!({"role": "assistant", "content": "a"})
    );
}

#[test]
fn a_closed_turn_keeps_that_it_thought_not_the_reasoning() {
    let turn = vec![
        json!({"role": "user", "content": "q"}),
        json!({"role": "assistant", "content": null, "reasoning": "plan", "tool_calls": []}),
    ];
    assert_eq!(
        without_reasoning(&turn),
        [
            json!({"role": "user", "content": "q"}),
            json!({"role": "assistant", "content": null, "tool_calls": [], "thought": true}),
        ]
    );
}

#[test]
fn a_notice_rides_on_the_last_message_for_one_request() {
    let msgs = vec![json!({"role": "user", "content": "hi"})];
    assert_eq!(
        with_notice(&msgs, "[n]"),
        [json!({"role": "user", "content": "hi\n\n[n]"})]
    );
    let parts = vec![json!({"role": "user", "content": [{"type": "text", "text": "look"}]})];
    assert_eq!(
        with_notice(&parts, "[n]")[0]["content"],
        json!([{"type": "text", "text": "look"}, {"type": "text", "text": "\n\n[n]"}])
    );
    let none = vec![json!({"role": "tool", "content": null})];
    assert_eq!(with_notice(&none, "[n]")[0]["content"], "\n\n[n]");
}

#[test]
fn clean_title() {
    use super::clean_title;
    assert_eq!(
        clean_title("Title: \"Fixing the SSH tunnel.\"\n").as_deref(),
        Some("Fixing the SSH tunnel")
    );
    assert_eq!(
        clean_title("<think>hmm</think>\n**Pod costs**").as_deref(),
        Some("Pod costs")
    );
    assert_eq!(clean_title("<think>never closed"), None);
    let long = clean_title(&"x ".repeat(80)).unwrap();
    assert!(long.ends_with('…'));
    assert_eq!(long.chars().count(), TITLE_CHARS);
    assert_eq!(
        clean_title("TITLE : Rust ports").as_deref(),
        Some("Rust ports")
    );
    assert_eq!(
        clean_title("Titles of books").as_deref(),
        Some("Titles of books")
    );
}

#[test]
fn the_title_names_the_first_exchange_with_an_answer() {
    let messages = vec![
        json!({"role": "user", "content": [{"type": "text", "text": "see"}, {"type": "image_url"}, {"type": "text", "text": "this"}]}),
        json!({"role": "assistant", "content": "[no answer: the reply hit the token limit first.]"}),
        json!({"role": "user", "content": "again"}),
        json!({"role": "assistant", "content": "It is a cat."}),
    ];
    let (user, reply) = title_pair(&messages).unwrap();
    assert_eq!(reply, "It is a cat.");
    let body = settings(&[]).title_body(user, reply);
    assert_eq!(
        body["messages"][0]["content"],
        "Write a title of 3 to 6 words for the conversation below. Reply with the title only: \
         no quotes, no trailing punctuation, no preamble.\n\nUser: see this\n\nAssistant: It is a cat."
    );
    assert_eq!(body["max_tokens"], 20);
    assert_eq!(
        body["chat_template_kwargs"],
        json!({"enable_thinking": false})
    );
    assert_eq!(title_pair(&messages[..2]), None);
}

/// At most MAX_IMAGES_PER_PROMPT images in a request, the ones nearest the
/// end (kb d191); one given by address goes as text too. The saved chat is
/// not touched.
#[test]
fn a_request_carries_the_last_four_images() {
    let image = |url: &str| json!({"type": "image_url", "image_url": {"url": url}});
    let text = json!({"type": "text", "text": "[image]"});
    let msgs = vec![
        json!({"role": "user", "content": [image("data:,1"), image("data:,2")]}),
        json!({"role": "assistant", "content": "two"}),
        json!({"role": "user", "content": [image("https://example.com/3.png"), image("data:,4")]}),
        json!({"role": "assistant", "content": "two more"}),
        json!({"role": "user", "content": [image("data:,5"), image("data:,6")]}),
    ];
    let body = settings(&[]).payload(&msgs, &[], Tools::Auto, true);
    let sent: Vec<&Value> = body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|m| m["content"].as_array())
        .flatten()
        .collect();
    assert_eq!(
        sent,
        [
            &text,
            &image("data:,2"),
            &text,
            &image("data:,4"),
            &image("data:,5"),
            &image("data:,6")
        ]
    );
    assert_eq!(msgs[0]["content"][0], image("data:,1"));
    // None at all: the model is told it cannot see them (kb d210).
    let none = settings(&[("MAX_IMAGES_PER_PROMPT", "0")]).payload(&msgs, &[], Tools::Auto, true);
    let omitted = json!({"type": "text",
                         "text": "[image content omitted because you do not support image input]"});
    assert_eq!(none["messages"][4]["content"], json!([omitted, omitted]));
    assert!(
        Settings::from_config(
            &{
                let mut cfg = Config::defaults();
                cfg.set("MAX_IMAGES_PER_PROMPT", "four");
                cfg
            },
            "m".into(),
            true
        )
        .is_err()
    );
}
