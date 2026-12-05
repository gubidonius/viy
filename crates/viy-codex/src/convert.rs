//! A Chat Completions request as Codex takes it, and Codex's answer as a
//! Chat Completions reply.
//!
//! The leading system messages are the thread's base instructions; every
//! later message is an [`Entry`]: the [`Mark`] that says whether a thread
//! already holds it, and the raw Responses items that carry it into a
//! thread (`thread/inject_items`), as the chat wrote it. A user message is
//! also the input of the turn it starts; a tool message is also the answer
//! to the `item/tool/call` it answers.

use std::hash::Hash as _;
use std::hash::Hasher as _;

use serde_json::Value;
use serde_json::json;

/// What a thread holds of one message, to tell whether a request's history
/// continues it. An assistant message is known by its tool calls' ids, not
/// its text: the thread holds the reply as the model gave it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mark {
    User(u64),
    Assistant(Vec<String>),
    Tool(String, u64),
    Developer(u64),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub mark: Mark,
    /// Raw Responses API items.
    pub items: Vec<Value>,
    /// A user message's content as a turn's input (`UserInput` items).
    pub input: Option<Vec<Value>>,
    /// A tool message's content as a dynamic tool call's answer.
    pub output: Option<Value>,
}

/// A chat request, read.
#[derive(Debug, Clone, PartialEq)]
pub struct Parsed {
    pub instructions: String,
    pub entries: Vec<Entry>,
    /// The thread's dynamic tools (`DynamicToolSpec`).
    pub tools: Vec<Value>,
    /// `tool_choice: "none"`: the tools are in the thread but not to be
    /// called on this request.
    pub tools_off: bool,
    pub model: String,
    pub effort: Option<String>,
    pub stream: bool,
    /// What a thread must have been started with to take this request:
    /// the instructions and the tools.
    pub key: u64,
}

impl Parsed {
    pub fn marks(&self) -> impl Iterator<Item = &Mark> {
        self.entries.iter().map(|e| &e.mark)
    }

    pub fn calls_tool(&self, name: &str) -> bool {
        self.tools.iter().any(|t| t["name"] == name)
    }
}

/// Reads a `/v1/chat/completions` body.
pub fn parse(body: &Value) -> Result<Parsed, String> {
    let messages = body["messages"]
        .as_array()
        .ok_or("the request has no messages")?;
    let lead = messages
        .iter()
        .take_while(|m| m["role"] == "system")
        .count();
    let instructions = messages[..lead]
        .iter()
        .map(|m| text_of(&m["content"]))
        .collect::<Vec<_>>()
        .join("\n\n");
    let entries = messages[lead..]
        .iter()
        .map(entry)
        .collect::<Result<Vec<_>, _>>()?;
    let tools: Vec<Value> = body["tools"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|t| t["type"] == "function")
        .map(|t| {
            let f = &t["function"];
            json!({
                "type": "function",
                "name": f["name"],
                "description": f["description"].as_str().unwrap_or_default(),
                "inputSchema": if f["parameters"].is_object() {
                    f["parameters"].clone()
                } else {
                    json!({"type": "object", "properties": {}})
                },
            })
        })
        .collect();
    let mut key = std::hash::DefaultHasher::new();
    instructions.hash(&mut key);
    serde_json::to_string(&tools)
        .unwrap_or_default()
        .hash(&mut key);
    Ok(Parsed {
        instructions,
        entries,
        tools_off: body["tool_choice"] == "none",
        tools,
        model: body["model"].as_str().unwrap_or_default().to_string(),
        effort: body["reasoning_effort"].as_str().map(str::to_string),
        stream: body["stream"] != false,
        key: key.finish(),
    })
}

fn entry(m: &Value) -> Result<Entry, String> {
    let content = &m["content"];
    match m["role"].as_str().unwrap_or_default() {
        "user" => Ok(Entry {
            mark: Mark::User(hash(content)),
            items: vec![json!({
                "type": "message",
                "role": "user",
                "content": parts(content, "input_text"),
            })],
            input: Some(user_input(content)),
            output: None,
        }),
        "assistant" => {
            let text = text_of(content);
            let mut items = Vec::new();
            if !text.is_empty() {
                items.push(json!({
                    "type": "message",
                    "role": "assistant",
                    "content": [{"type": "output_text", "text": text}],
                }));
            }
            let mut ids = Vec::new();
            for call in m["tool_calls"].as_array().into_iter().flatten() {
                let id = call["id"].as_str().unwrap_or_default().to_string();
                items.push(json!({
                    "type": "function_call",
                    "call_id": id,
                    "name": call["function"]["name"],
                    "arguments": call["function"]["arguments"].as_str().unwrap_or("{}"),
                }));
                ids.push(id);
            }
            Ok(Entry {
                mark: Mark::Assistant(ids),
                items,
                input: None,
                output: None,
            })
        }
        "tool" => {
            let id = m["tool_call_id"].as_str().unwrap_or_default().to_string();
            let output = match content {
                Value::Array(_) => parts(content, "input_text"),
                _ => json!(text_of(content)),
            };
            Ok(Entry {
                mark: Mark::Tool(id.clone(), hash(content)),
                items: vec![json!({
                    "type": "function_call_output",
                    "call_id": id,
                    "output": output,
                })],
                input: None,
                output: Some(json!({
                    "contentItems": tool_answer(content),
                    "success": true,
                })),
            })
        }
        "system" | "developer" => Ok(Entry {
            mark: Mark::Developer(hash(content)),
            items: vec![json!({
                "type": "message",
                "role": "developer",
                "content": parts(content, "input_text"),
            })],
            input: None,
            output: None,
        }),
        other => Err(format!("a message with role {other:?} cannot be sent")),
    }
}

/// The content's text: a string, or its text parts joined.
pub fn text_of(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|p| p["text"].as_str())
            .collect::<Vec<_>>()
            .join(""),
        _ => String::new(),
    }
}

/// Chat content as Responses content parts: text as `text_kind`, images as
/// `input_image`.
fn parts(content: &Value, text_kind: &str) -> Value {
    match content {
        Value::Array(parts) => Value::Array(
            parts
                .iter()
                .filter_map(|p| match p["type"].as_str() {
                    Some("text") => Some(json!({"type": text_kind, "text": p["text"]})),
                    Some("image_url") => Some(json!({
                        "type": "input_image",
                        "image_url": p["image_url"]["url"],
                    })),
                    _ => None,
                })
                .collect(),
        ),
        other => json!([{"type": text_kind, "text": text_of(other)}]),
    }
}

/// A user message as a turn's input.
fn user_input(content: &Value) -> Vec<Value> {
    let text = |t: &Value| json!({"type": "text", "text": t, "text_elements": []});
    match content {
        Value::Array(parts) => parts
            .iter()
            .filter_map(|p| match p["type"].as_str() {
                Some("text") => Some(text(&p["text"])),
                Some("image_url") => Some(json!({"type": "image", "url": p["image_url"]["url"]})),
                _ => None,
            })
            .collect(),
        other => vec![text(&json!(text_of(other)))],
    }
}

/// A tool message as a dynamic tool call's content items.
fn tool_answer(content: &Value) -> Vec<Value> {
    match content {
        Value::Array(parts) => parts
            .iter()
            .filter_map(|p| match p["type"].as_str() {
                Some("text") => Some(json!({"type": "inputText", "text": p["text"]})),
                Some("image_url") => Some(json!({
                    "type": "inputImage",
                    "imageUrl": p["image_url"]["url"],
                })),
                _ => None,
            })
            .collect(),
        other => vec![json!({"type": "inputText", "text": text_of(other)})],
    }
}

/// A message's content, known without the one-request notice the chat
/// appends to the last message (`[viy: ...]` after a blank line,
/// `payload::with_notice`): the next request carries the same message
/// without it, and the thread holds it as it was sent.
fn hash(content: &Value) -> u64 {
    let mut h = std::hash::DefaultHasher::new();
    match content {
        Value::String(s) => without_notice(s).hash(&mut h),
        Value::Array(parts) => {
            let n = parts.len();
            for (i, p) in parts.iter().enumerate() {
                // The notice is a text part of its own at the end.
                if i + 1 == n
                    && p["type"] == "text"
                    && p["text"]
                        .as_str()
                        .is_some_and(|t| without_notice(t).is_empty())
                {
                    continue;
                }
                p.to_string().hash(&mut h);
            }
        }
        other => other.to_string().hash(&mut h),
    }
    h.finish()
}

fn without_notice(text: &str) -> &str {
    match text.rfind("\n\n[viy: ") {
        Some(at) if text.ends_with(']') => &text[..at],
        _ => text,
    }
}

/// One Chat Completions stream chunk carrying `delta`.
pub fn delta_chunk(delta: Value) -> Value {
    json!({"object": "chat.completion.chunk", "choices": [{"index": 0, "delta": delta}]})
}

/// The chunk that ends a reply.
pub fn finish_chunk(reason: &str) -> Value {
    json!({
        "object": "chat.completion.chunk",
        "choices": [{"index": 0, "delta": {}, "finish_reason": reason}],
    })
}

/// Codex's `TokenUsageBreakdown` as Chat Completions usage.
pub fn usage(last: &Value) -> Value {
    json!({
        "prompt_tokens": last["inputTokens"],
        "completion_tokens": last["outputTokens"],
        "total_tokens": last["totalTokens"],
        "prompt_tokens_details": {"cached_tokens": last["cachedInputTokens"]},
        "completion_tokens_details": {"reasoning_tokens": last["reasoningOutputTokens"]},
    })
}

#[cfg(test)]
#[path = "convert_tests.rs"]
mod tests;
