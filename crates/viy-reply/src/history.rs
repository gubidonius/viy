//! A request's history as a route holds it: one [`Mark`] per message.

use std::collections::HashSet;
use std::hash::Hash as _;
use std::hash::Hasher as _;

use serde_json::Value;

/// What a route holds of one message, to tell whether a request's history
/// continues it. An assistant message is known by its tool calls' ids, not
/// its text: the route holds the reply as the model gave it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mark {
    User(u64),
    Assistant(Vec<String>),
    Tool(String, u64),
    Developer(u64),
}

impl Mark {
    /// The mark of one Chat Completions message.
    pub fn of(message: &Value) -> Result<Self, String> {
        let content = &message["content"];
        match message["role"].as_str().unwrap_or_default() {
            "user" => Ok(Self::User(content_hash(content))),
            "assistant" => Ok(Self::Assistant(
                message["tool_calls"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|c| c["id"].as_str().unwrap_or_default().to_string())
                    .collect(),
            )),
            "tool" => Ok(Self::Tool(
                message["tool_call_id"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string(),
                content_hash(content),
            )),
            "system" | "developer" => Ok(Self::Developer(content_hash(content))),
            other => Err(format!("a message with role {other:?} cannot be sent")),
        }
    }
}

/// Whether a request whose history is `marks` continues one that holds
/// `held`: all of it and then something new; when the holder waits on the
/// tool calls `waiting`, exactly their results, in any order.
pub fn continues(held: &[Mark], marks: &[Mark], waiting: &[String]) -> bool {
    if marks.len() <= held.len() || held.iter().zip(marks).any(|(a, b)| a != b) {
        return false;
    }
    let rest = &marks[held.len()..];
    if waiting.is_empty() {
        return true;
    }
    let answered: HashSet<&str> = rest
        .iter()
        .filter_map(|m| match m {
            Mark::Tool(id, _) => Some(id.as_str()),
            _ => None,
        })
        .collect();
    rest.len() == waiting.len()
        && answered.len() == rest.len()
        && waiting.iter().all(|c| answered.contains(c.as_str()))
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

/// A message's content, known without the one-request notice the chat
/// appends to the last message (`[viy: ...]` after a blank line,
/// `payload::with_notice`): the next request carries the same message
/// without it, and the route holds it as it was sent.
pub fn content_hash(content: &Value) -> u64 {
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

#[cfg(test)]
#[path = "history_tests.rs"]
mod tests;
