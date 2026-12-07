//! What a request to the model carries: rpctl's `_payload` (chat.py
//! 1032-1061), the message repairs it applies, the one-request notices, and
//! the background title request (chat.py 2777-2822, `clean_title`).
//! Messages are JSON objects as the server takes them, `role` and `content`
//! first, with rp's own marks (`thought`, `reasoning`) removed where rp
//! removes them.

use serde_json::Map;
use serde_json::Value;
use serde_json::json;
use viy_config::Config;

/// Sent on a turn's last allowed request (rpctl kb f064, f065).
pub const TOOL_BUDGET_NOTICE: &str = "[viy: tool-call budget for this turn is used up. Do not \
    call any more tools. Give your final answer now from what you already have, and say briefly \
    what you could not verify.]";

/// Sent when a request ended with reasoning but no answer text.
pub const NO_ANSWER_NOTICE: &str = "[viy: your last reply ended without an answer to the \
    user. Do not call any more tools. Give your final answer now from what you already have, and \
    say briefly what you could not verify.]";

/// The title request's prompt; `{user}` and `{assistant}` are filled in.
const TITLE_PROMPT: &str = "Write a title of 3 to 6 words for the conversation below. Reply \
    with the title only: no quotes, no trailing punctuation, no preamble.\n\nUser: {user}\n\n\
    Assistant: {assistant}";

/// How long a title may be, rpctl `sessions.TITLE_CHARS`.
pub const TITLE_CHARS: usize = 60;

/// How a request offers the tools.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tools {
    /// Offered as usual.
    Auto,
    /// In the prompt, so the prefix cache still hits, but not callable.
    None,
    /// Left out of the request.
    Omit,
}

/// The sampling settings and model of a chat's requests.
#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    pub model: String,
    /// Whether the server is vLLM, which takes `top_k` and
    /// `chat_template_kwargs`.
    pub is_vllm: bool,
    pub temperature: f64,
    pub top_p: f64,
    pub top_k: i64,
    pub reasoning_effort: String,
    /// Whether the server reads `reasoning_effort` at the top of the body,
    /// as OpenAI's API names it: the ChatGPT route (kb d204).
    pub effort_field: bool,
    /// Where the effort is a field, the one a request that should not
    /// think much sends (a title, a reply without the trace): `low`, or
    /// `none` on abliteration.ai, whose models think at `low` too: 2048
    /// tokens of reasoning and no title on Abliterated Model (kb d210).
    pub least_effort: &'static str,
    pub max_tokens: i64,
    /// The images a request carries at most (`MAX_IMAGES_PER_PROMPT`, kb
    /// d191), on every engine.
    pub max_images: usize,
}

impl Settings {
    /// From TEMPERATURE, TOP_P, TOP_K, REASONING_EFFORT, MAX_TOKENS and
    /// MAX_IMAGES_PER_PROMPT; a value that is not a number is an error, as
    /// it ends rp's chat.
    pub fn from_config(cfg: &Config, model: String, is_vllm: bool) -> Result<Self, String> {
        fn number<T: std::str::FromStr>(
            cfg: &Config,
            key: &str,
            default: &str,
        ) -> Result<T, String> {
            let text = cfg.get(key).unwrap_or(default);
            text.trim()
                .parse()
                .map_err(|_| format!("{key}={text:?} is not a number"))
        }
        Ok(Self {
            model,
            is_vllm,
            temperature: number(cfg, "TEMPERATURE", "1.0")?,
            top_p: number(cfg, "TOP_P", "0.95")?,
            top_k: number(cfg, "TOP_K", "20")?,
            reasoning_effort: cfg.get("REASONING_EFFORT").unwrap_or("medium").to_string(),
            effort_field: false,
            least_effort: LEAST_EFFORT,
            max_tokens: number(cfg, "MAX_TOKENS", "4096")?,
            max_images: number(cfg, "MAX_IMAGES_PER_PROMPT", "4")?,
        })
    }

    /// The body of a streamed chat request. `specs` are the tools this chat
    /// offers; `think: false` turns the reasoning trace off, which changes
    /// only the end of the prompt, so the prefix cache still hits.
    pub fn payload(&self, msgs: &[Value], specs: &[Value], tools: Tools, think: bool) -> Value {
        let mut messages = without_thought(msgs);
        limit_images(&mut messages, self.max_images);
        let mut body = json!({
            "model": self.model,
            // Also repairs chats saved before broken calls were caught.
            "messages": with_valid_tool_args(&messages),
            "stream": true,
            "temperature": self.temperature,
            "top_p": self.top_p,
            "max_tokens": self.max_tokens,
            "stream_options": {"include_usage": true},
        });
        if self.is_vllm {
            body["top_k"] = json!(self.top_k);
            // preserve_thinking off: the template keeps the reasoning of the
            // turn in progress and drops older turns', which would otherwise
            // fill the context.
            body["chat_template_kwargs"] = if think {
                json!({"reasoning_effort": self.reasoning_effort, "preserve_thinking": false})
            } else {
                json!({"enable_thinking": false, "preserve_thinking": false})
            };
        }
        if self.effort_field {
            body["reasoning_effort"] = json!(if think {
                self.reasoning_effort.as_str()
            } else {
                self.least_effort
            });
        }
        if !specs.is_empty() && tools != Tools::Omit {
            body["tools"] = Value::Array(specs.to_vec());
            body["tool_choice"] = json!(if tools == Tools::None { "none" } else { "auto" });
        }
        body
    }

    /// The background title request for a chat whose first user message is
    /// `user` and first real reply `reply`.
    pub fn title_body(&self, user: &Value, reply: &str) -> Value {
        // A `!` command's output is not what the chat is about.
        let typed = crate::shell::typed_parts(&user["content"]).join(" ");
        let prompt = TITLE_PROMPT
            .replace("{user}", &chars(&typed, 2000))
            .replace("{assistant}", &chars(reply, 2000));
        let mut body = json!({
            "model": self.model,
            "stream": false,
            "max_tokens": 20,
            "temperature": 0.3,
            "messages": [{"role": "user", "content": prompt}],
        });
        if self.is_vllm {
            // Qwen3's template thinks by default; 20 tokens of <think> is no title.
            body["chat_template_kwargs"] = json!({"enable_thinking": false});
        }
        if self.effort_field {
            body["reasoning_effort"] = json!(self.least_effort);
            // The reasoning counts toward the reply's tokens on
            // abliteration.ai's models, which think however little the
            // effort (kb d210); the subscription routes do not read it.
            body["max_tokens"] = json!(TITLE_TOKENS_THINKING);
        }
        body
    }
}

/// The effort of a request that should not think much (a title, a reply
/// without the trace) where the effort is a field; a model without it
/// thinks at its default.
pub const LEAST_EFFORT: &str = "low";

/// A title request's reply budget where the model thinks first.
const TITLE_TOKENS_THINKING: i64 = 2048;

/// The first `n` characters of `text`.
fn chars(text: &str, n: usize) -> String {
    text.chars().take(n).collect()
}

/// The first message that may name a chat: the first user message, and the
/// first assistant reply with text that is not a bracketed placeholder.
pub fn title_pair(messages: &[Value]) -> Option<(&Value, &str)> {
    let user = messages.iter().find(|m| m["role"] == "user")?;
    let reply = messages.iter().find_map(|m| {
        let text = m["content"].as_str()?;
        (m["role"] == "assistant" && !text.trim().is_empty() && !text.starts_with('['))
            .then_some(text)
    })?;
    Some((user, reply))
}

/// A model's title reply, reduced to one plain line, or `None`.
pub fn clean_title(text: &str) -> Option<String> {
    let text = without_think(text);
    let line = text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or_default();
    let line = strip_title_label(line);
    let line = line
        .trim()
        .trim_matches(|c| "*#`\"'“”‘’ ".contains(c))
        .trim_end_matches(['.', '!', ':', ';', ','])
        .trim();
    if line.is_empty() {
        return None;
    }
    if line.chars().count() > TITLE_CHARS {
        let cut: String = line.chars().take(TITLE_CHARS - 1).collect();
        return Some(format!("{}…", cut.trim_end()));
    }
    Some(line.to_string())
}

/// `text` without its `<think>` blocks; one never closed runs to the end.
fn without_think(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find("<think>") {
        out.push_str(&rest[..start]);
        let after = &rest[start + "<think>".len()..];
        match after.find("</think>") {
            Some(end) => rest = &after[end + "</think>".len()..],
            None => return out,
        }
    }
    out.push_str(rest);
    out
}

/// `line` without a leading `Title:`, in any case.
fn strip_title_label(line: &str) -> &str {
    let Some(rest) = line
        .get(..5)
        .filter(|head| head.eq_ignore_ascii_case("title"))
        .and_then(|_| line.get(5..))
    else {
        return line;
    };
    let rest = rest.trim_start();
    match rest.strip_prefix(':') {
        Some(after) => after.trim_start(),
        None => line,
    }
}

/// True when a tool call's arguments are a JSON object, which vLLM parses
/// every past call's arguments into before rendering the template.
pub fn args_ok(args: &Value) -> bool {
    args.as_str()
        .and_then(|a| serde_json::from_str::<Value>(a).ok())
        .is_some_and(|v| v.is_object())
}

/// `msgs` with every past tool call's arguments a JSON object: a reply cut
/// off at max_tokens mid-call leaves unterminated JSON, and vLLM then
/// refuses every later request with HTTP 400. Such arguments become `{}`;
/// the call's tool result already says it did not run.
pub fn with_valid_tool_args(msgs: &[Value]) -> Vec<Value> {
    msgs.iter()
        .map(|m| {
            let Some(calls) = m.get("tool_calls").and_then(Value::as_array) else {
                return m.clone();
            };
            if calls.iter().all(|tc| args_ok(&tc["function"]["arguments"])) {
                return m.clone();
            }
            let mut m = m.clone();
            if let Some(calls) = m["tool_calls"].as_array_mut() {
                for tc in calls {
                    if !args_ok(&tc["function"]["arguments"]) {
                        tc["function"]["arguments"] = json!("{}");
                    }
                }
            }
            m
        })
        .collect()
}

/// At most `keep` images in `msgs`, the ones nearest the end (kb d191):
/// an earlier image goes as `[image]` text, and so does one not given as a
/// data URL (an older chat's `/image <url>`, which the pod would fetch).
/// With `keep` 0 (a model that reads no images) the text says so, in
/// Codex's words: Large v2 given `[image]` named three colours it never saw
/// (bench s2, 2026-12-06; kb d210). Only the request changes; the saved
/// chat keeps every image.
pub fn limit_images(msgs: &mut [Value], keep: usize) {
    let shown = if keep == 0 { NO_IMAGE_INPUT } else { "[image]" };
    let mut left = keep;
    for m in msgs.iter_mut().rev() {
        let Some(parts) = m.get_mut("content").and_then(Value::as_array_mut) else {
            continue;
        };
        for part in parts.iter_mut().rev() {
            if part["type"] != "image_url" {
                continue;
            }
            let data = part["image_url"]["url"]
                .as_str()
                .is_some_and(|url| url.starts_with("data:"));
            if data && left > 0 {
                left -= 1;
            } else {
                *part = json!({"type": "text", "text": shown});
            }
        }
    }
}

/// An image in a request to a model that reads none: Codex's
/// `UnsupportedMedia::IMAGE` text.
pub const NO_IMAGE_INPUT: &str = "[image content omitted because you do not support image input]";

/// `msgs` without the `thought` marks, which are for /resume, not the
/// server.
pub fn without_thought(msgs: &[Value]) -> Vec<Value> {
    msgs.iter().map(|m| without_key(m, "thought")).collect()
}

/// `msgs` minus the reasoning carried through a turn's tool rounds: once the
/// turn is over the template no longer renders it. What stays is `thought`,
/// so /resume can show that the model thought there.
pub fn without_reasoning(msgs: &[Value]) -> Vec<Value> {
    msgs.iter()
        .map(|m| {
            if m.get("reasoning").is_none() {
                return m.clone();
            }
            let mut m = without_key(m, "reasoning");
            m["thought"] = json!(true);
            m
        })
        .collect()
}

fn without_key(m: &Value, key: &str) -> Value {
    match m {
        Value::Object(map) if map.contains_key(key) => Value::Object(
            map.iter()
                .filter(|(k, _)| *k != key)
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect::<Map<_, _>>(),
        ),
        _ => m.clone(),
    }
}

/// A copy of `msgs` with `notice` appended to the last message, for one
/// request only: the history keeps the message as it was.
pub fn with_notice(msgs: &[Value], notice: &str) -> Vec<Value> {
    let mut out = msgs.to_vec();
    if let Some(last) = out.last_mut() {
        let tail = format!("\n\n{notice}");
        match &mut last["content"] {
            Value::Array(parts) => parts.push(json!({"type": "text", "text": tail})),
            content => {
                let text = content.as_str().unwrap_or_default();
                *content = json!(format!("{text}{tail}"));
            }
        }
    }
    out
}

#[cfg(test)]
#[path = "payload_tests.rs"]
mod tests;
