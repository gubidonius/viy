//! A Chat Completions request as Claude Code takes it.
//!
//! The leading system messages are the system prompt (`--system-prompt`);
//! every later message is an [`Entry`]: its [`Mark`] and the message as
//! Claude sees it, a role and content blocks. A tool call is a `tool_use`
//! of the relay's tool (`mcp__local__<name>`), its result a `tool_result`
//! in a user message, a system message after the first a user message's
//! text. A history goes into a new process as a session file of these
//! ([`seed`]) and the user messages after it, on stdin ([`input`]).

use std::hash::Hash as _;
use std::hash::Hasher as _;

use serde_json::Value;
use serde_json::json;
use viy_reply::Mark;
use viy_reply::text_of;

use crate::home::SERVER;

/// Who a message is from, as Claude sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    User,
    Assistant,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub mark: Mark,
    pub role: Role,
    /// Messages API content blocks.
    pub content: Vec<Value>,
}

/// A chat request, read.
#[derive(Debug, Clone, PartialEq)]
pub struct Parsed {
    pub system: String,
    pub entries: Vec<Entry>,
    /// The chat's tools as MCP tools (`name`, `description`,
    /// `inputSchema`).
    pub tools: Vec<Value>,
    /// `tool_choice: "none"`: the tools are offered but not to be called
    /// on this request.
    pub tools_off: bool,
    pub model: String,
    pub effort: Option<String>,
    pub stream: bool,
    /// What a process must have been started with to take this request:
    /// the system prompt, the tools, the model and the effort.
    pub key: u64,
}

impl Parsed {
    pub fn marks(&self) -> Vec<Mark> {
        self.entries.iter().map(|e| e.mark.clone()).collect()
    }

    pub fn offers(&self, name: &str) -> bool {
        self.tools.iter().any(|t| t["name"] == name)
    }
}

/// The name Claude Code gives the chat's tool `name` (kb f213).
pub fn tool_name(name: &str) -> String {
    format!("mcp__{SERVER}__{name}")
}

/// The chat's tool a name Claude Code sent stands for, if it is one of
/// the relay's.
pub fn chat_tool(name: &str) -> Option<&str> {
    name.strip_prefix("mcp__")?
        .strip_prefix(SERVER)?
        .strip_prefix("__")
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
    let system = messages[..lead]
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
    let model = body["model"].as_str().unwrap_or_default().to_string();
    let effort = body["reasoning_effort"].as_str().map(str::to_string);
    let mut key = std::hash::DefaultHasher::new();
    system.hash(&mut key);
    serde_json::to_string(&tools)
        .unwrap_or_default()
        .hash(&mut key);
    model.hash(&mut key);
    effort.hash(&mut key);
    Ok(Parsed {
        system,
        entries,
        tools_off: body["tool_choice"] == "none",
        tools,
        model,
        effort,
        stream: body["stream"] != false,
        key: key.finish(),
    })
}

fn entry(m: &Value) -> Result<Entry, String> {
    let mark = Mark::of(m)?;
    let content = &m["content"];
    let (role, content) = match m["role"].as_str().unwrap_or_default() {
        "assistant" => {
            let mut blocks = Vec::new();
            let text = text_of(content);
            if !text.is_empty() {
                blocks.push(json!({"type": "text", "text": text}));
            }
            for call in m["tool_calls"].as_array().into_iter().flatten() {
                let input = call["function"]["arguments"]
                    .as_str()
                    .and_then(|a| serde_json::from_str::<Value>(a).ok())
                    .filter(Value::is_object)
                    .unwrap_or_else(|| json!({}));
                blocks.push(json!({
                    "type": "tool_use",
                    "id": call["id"],
                    "name": tool_name(call["function"]["name"].as_str().unwrap_or_default()),
                    "input": input,
                }));
            }
            (Role::Assistant, blocks)
        }
        "tool" => {
            let blocks = blocks(content);
            let result = match blocks.as_slice() {
                [one] if one["type"] == "text" => one["text"].clone(),
                _ => Value::Array(blocks),
            };
            (
                Role::User,
                vec![json!({
                    "type": "tool_result",
                    "tool_use_id": m["tool_call_id"],
                    "content": result,
                })],
            )
        }
        _ => (Role::User, blocks(content)),
    };
    Ok(Entry {
        mark,
        role,
        content,
    })
}

/// Chat content as text and image blocks; empty text left out, as the
/// Messages API refuses it.
fn blocks(content: &Value) -> Vec<Value> {
    match content {
        Value::Array(parts) => parts
            .iter()
            .filter_map(|p| match p["type"].as_str() {
                Some("text") => p["text"]
                    .as_str()
                    .filter(|t| !t.is_empty())
                    .map(|t| json!({"type": "text", "text": t})),
                Some("image_url") => p["image_url"]["url"].as_str().map(image),
                _ => None,
            })
            .collect(),
        other => {
            let text = text_of(other);
            if text.is_empty() {
                Vec::new()
            } else {
                vec![json!({"type": "text", "text": text})]
            }
        }
    }
}

/// An image block from a URL: a `data:` URL's bytes, or the URL itself.
fn image(url: &str) -> Value {
    if let Some(rest) = url.strip_prefix("data:")
        && let Some((media, data)) = rest.split_once(";base64,")
    {
        return json!({
            "type": "image",
            "source": {"type": "base64", "media_type": media, "data": data},
        });
    }
    json!({"type": "image", "source": {"type": "url", "url": url}})
}

/// The messages of `entries` as Claude takes them: empty ones left out,
/// and one message of each run of the same role.
pub fn messages(entries: &[Entry]) -> Vec<(Role, Vec<Value>)> {
    let mut out: Vec<(Role, Vec<Value>)> = Vec::new();
    for e in entries.iter().filter(|e| !e.content.is_empty()) {
        match out.last_mut() {
            Some((role, content)) if *role == e.role => content.extend(e.content.iter().cloned()),
            _ => out.push((e.role, e.content.clone())),
        }
    }
    out
}

/// How many of `entries` a new process is seeded with: up to the last
/// reply and the results of its tool calls. The rest, the user's messages
/// after it, are the input that starts its turn.
///
/// Claude Code 2.1.337 resumes a session that ends on a call without its
/// result by adding a result of its own ("[Tool call interrupted ...]")
/// and drops tool results sent on stdin, so the results go in the seed;
/// after a seed that ends on them it adds its reply "No response
/// requested." before the new message (offline probes, WP 9.71).
pub fn seeded(entries: &[Entry]) -> usize {
    let Some(reply) = entries.iter().rposition(|e| e.role == Role::Assistant) else {
        return 0;
    };
    let results = entries[reply + 1..]
        .iter()
        .take_while(|e| matches!(e.mark, Mark::Tool(..)))
        .count();
    reply + 1 + results
}

/// One user message on Claude Code's stdin (`--input-format
/// stream-json`).
pub fn input(content: &[Value]) -> Value {
    json!({
        "type": "user",
        "message": {"role": "user", "content": content},
        "parent_tool_use_id": null,
    })
}

/// A session file Claude Code resumes (`--resume <path>`) holding
/// `entries`, as the rows Claude Code writes itself (kb f211): a chain of
/// user and assistant rows of session `session`, in `cwd`.
pub fn seed(entries: &[Entry], session: &str, cwd: &str, model: &str, now: &str) -> String {
    let mut out = String::new();
    let mut parent = Value::Null;
    for (i, (role, content)) in messages(entries).into_iter().enumerate() {
        let uuid = row_id(session, i);
        let mut row = json!({
            "type": if role == Role::User { "user" } else { "assistant" },
            "uuid": uuid,
            "parentUuid": parent,
            "sessionId": session,
            "isSidechain": false,
            "userType": "external",
            "cwd": cwd,
            "timestamp": now,
        });
        row["message"] = if role == Role::User {
            json!({"role": "user", "content": content})
        } else {
            let calls = content.iter().any(|b| b["type"] == "tool_use");
            json!({
                "id": format!("msg_{}", uuid.replace('-', "")),
                "type": "message",
                "role": "assistant",
                "model": model,
                "content": content,
                "stop_reason": if calls { "tool_use" } else { "end_turn" },
                "stop_sequence": null,
                "usage": {"input_tokens": 0, "output_tokens": 0},
            })
        };
        out.push_str(&row.to_string());
        out.push('\n');
        parent = json!(uuid);
    }
    out
}

/// The `i`th row's id in session `session`: a UUID made of the two.
fn row_id(session: &str, i: usize) -> String {
    let mut h = std::hash::DefaultHasher::new();
    (session, i).hash(&mut h);
    let a = h.finish();
    (session, i, a).hash(&mut h);
    let b = h.finish();
    uuid(a, b)
}

/// A version 4 UUID's text from 128 bits.
pub fn uuid(a: u64, b: u64) -> String {
    let a = (a & 0xffff_ffff_ffff_0fff) | 0x4000;
    let b = (b & 0x3fff_ffff_ffff_ffff) | 0x8000_0000_0000_0000;
    format!(
        "{:08x}-{:04x}-{:04x}-{:04x}-{:012x}",
        a >> 32,
        (a >> 16) & 0xffff,
        a & 0xffff,
        b >> 48,
        b & 0xffff_ffff_ffff
    )
}

/// A tool message's entry as the MCP result of its call: its text and
/// images.
pub fn mcp_result(entry: &Entry) -> Value {
    let result = &entry
        .content
        .iter()
        .find(|b| b["type"] == "tool_result")
        .map_or(Value::Null, |b| b["content"].clone());
    let content: Vec<Value> = match result {
        Value::Array(blocks) => blocks
            .iter()
            .map(|b| match b["type"].as_str() {
                Some("image") if b["source"]["type"] == "base64" => json!({
                    "type": "image",
                    "data": b["source"]["data"],
                    "mimeType": b["source"]["media_type"],
                }),
                Some("image") => json!({
                    "type": "text",
                    "text": format!("[image: {}]", b["source"]["url"].as_str().unwrap_or_default()),
                }),
                _ => json!({"type": "text", "text": b["text"]}),
            })
            .collect(),
        other => vec![json!({"type": "text", "text": text_of(other)})],
    };
    json!({"content": content, "isError": false})
}

/// Messages API usage as Chat Completions usage: everything read counts as
/// the prompt, cache reads as its cached part.
pub fn usage(input: &Value, output: &Value) -> Value {
    let n = |v: &Value| v.as_u64().unwrap_or(0);
    let prompt = n(&input["input_tokens"])
        + n(&input["cache_creation_input_tokens"])
        + n(&input["cache_read_input_tokens"]);
    let completion = n(&output["output_tokens"]);
    json!({
        "prompt_tokens": prompt,
        "completion_tokens": completion,
        "total_tokens": prompt + completion,
        "prompt_tokens_details": {"cached_tokens": n(&input["cache_read_input_tokens"])},
    })
}

#[cfg(test)]
#[path = "convert_tests.rs"]
mod tests;
