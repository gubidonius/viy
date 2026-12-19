use std::future::Future;
use std::pin::Pin;

use serde::Deserialize;
use serde::Serialize;

use crate::NoticeEvent;

/// A question on its way to the user: resolves to the answer. The chat's
/// engine resolves it when [`crate::Op::QuestionAnswer`] arrives, a
/// terminal when a line is read.
pub type Asking = Pin<Box<dyn Future<Output = Answer> + Send>>;

/// A question the engine asks the user (an approval, the failover and resume
/// questions). The chat mode's yes is decided by the engine before a question
/// reaches the UI; the UI only shows and collects.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Question {
    /// Lets a chat mode answer for the user; `None` always waits
    /// (`/mount`'s "read-write?").
    pub kind: Option<QuestionKind>,
    pub prompt: String,
    pub choices: Choices,
    /// What Enter alone answers.
    pub default: Answer,
    /// What is answered with nobody to ask: no for every approval, the default
    /// for `viy up`'s questions.
    pub unattended: Answer,
    /// What is printed on the lines before the question (why it asks, the
    /// reviewer's verdict): shown with it, and kept with its answer.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reason: Vec<NoticeEvent>,
    /// What [`Choices::Pick`] picks from, in order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<String>,
    /// No chat mode but yolo answers it, whatever its kind (kb d200): with
    /// untrusted text in the chat, it could send data to a host nobody
    /// trusted (kb d196), or it runs outside the sandbox (kb d195).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub always_waits: bool,
    /// [`Answer::ThisChat`] is offered too: yes, and the same request is
    /// yes for the rest of this chat (a command run outside the sandbox,
    /// kb d195; Codex's `ApprovedForSession`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub this_chat: bool,
}

impl Question {
    /// `[y/N]`: Enter and no terminal both answer no.
    pub fn yes_no(kind: Option<QuestionKind>, prompt: impl Into<String>) -> Self {
        Self {
            kind,
            prompt: prompt.into(),
            choices: Choices::YesNo,
            default: Answer::No,
            unattended: Answer::No,
            reason: Vec::new(),
            options: Vec::new(),
            always_waits: false,
            this_chat: false,
        }
    }

    /// `[y/N/a=always]`: as [`Question::yes_no`], with "always" offered.
    pub fn yes_no_always(kind: Option<QuestionKind>, prompt: impl Into<String>) -> Self {
        Self {
            choices: Choices::YesNoAlways,
            ..Self::yes_no(kind, prompt)
        }
    }

    /// `[Y/n, q = cancel]` (`/rewind`'s "put them back?"): Enter is yes; `q`,
    /// Ctrl-C and nobody to ask cancel ([`Answer::Cancel`]). No chat mode
    /// answers it.
    pub fn yes_no_cancel(prompt: impl Into<String>) -> Self {
        Self {
            choices: Choices::YesNoCancel,
            default: Answer::Yes,
            unattended: Answer::Cancel,
            ..Self::yes_no(None, prompt)
        }
    }

    /// One of `options` (numbered lists: `/rewind`, `/resume`): Enter takes
    /// `default`, nobody to ask and `q` take none ([`Answer::No`]).
    pub fn pick(prompt: impl Into<String>, options: Vec<String>, default: u32) -> Self {
        Self {
            choices: Choices::Pick,
            default: Answer::Pick(default),
            options,
            ..Self::yes_no(None, prompt)
        }
    }

    /// The choices as written after the prompt: `[y/N]`, `[Y/n]` (when the
    /// default is yes), `[y/N/a=always]`, and for a pick `/rewind`'s `[1-3,
    /// Enter = 3, q = cancel]`.
    pub fn hint(&self) -> String {
        let hint = self.choices_hint();
        if self.this_chat {
            return format!("{}/c=this chat]", hint.trim_end_matches(']'));
        }
        hint
    }

    fn choices_hint(&self) -> String {
        match (self.choices, self.default) {
            (Choices::Pick, default) => {
                let enter = match default {
                    Answer::Pick(n) => format!(", Enter = {}", n + 1),
                    _ => String::new(),
                };
                format!("[1-{}{enter}, q = cancel]", self.options.len())
            }
            (Choices::YesNoCancel, Answer::No) => "[y/N, q = cancel]".into(),
            (Choices::YesNoCancel, _) => "[Y/n, q = cancel]".into(),
            (Choices::YesNo, Answer::No) => "[y/N]".into(),
            (Choices::YesNo, _) => "[Y/n]".into(),
            (_, Answer::No) => "[y/N/a=always]".into(),
            _ => "[Y/n/a=always]".into(),
        }
    }
}

/// The kinds of question a chat mode may answer, with their serialized names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum QuestionKind {
    /// A destructive command in the real workspace.
    Destructive,
    /// Read an env file that may hold API keys.
    SecretRead,
    /// Hand a task to Claude Code (`ask_claude`).
    Consult,
    /// A sandboxed command wants the internet.
    Network,
    /// `fetch_url` a page nothing vouched for.
    Fetch,
    /// Write the client's code, `.git`, `.venv`, env files...
    ProtectedWrite,
    /// Run on the host, outside the sandbox: the model asked for it
    /// (`require_escalated`, kb d195), or the sandbox is broken.
    Unsandboxed,
    /// A command on a server the user lent with `/ssh`.
    Remote,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Choices {
    YesNo,
    YesNoAlways,
    /// Yes, no, or neither: the question's whole command is called off.
    YesNoCancel,
    /// One of [`Question::options`].
    Pick,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Answer {
    Yes,
    No,
    /// Yes, and remember it (only offered with [`Choices::YesNoAlways`]).
    Always,
    /// Yes, and the same request is yes for the rest of this chat (only
    /// offered with [`Question::this_chat`]).
    ThisChat,
    /// Call the whole thing off (only with [`Choices::YesNoCancel`];
    /// Codex's `ReviewDecision::Abort`).
    Cancel,
    /// The option at this index (only with [`Choices::Pick`]).
    Pick(u32),
}

/// Text the user typed that must never be shown, logged or traced: a PIN.
/// Its `Debug` prints no character of it; [`Secret::expose`] is the one
/// way to read it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Secret(String);

impl Secret {
    pub fn new(text: impl Into<String>) -> Self {
        Self(text.into())
    }

    /// The text, for the one place that needs it (tok's environment).
    pub fn expose(&self) -> &str {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(..)")
    }
}

/// What a hidden-input box asks for: its prompt, and, for a credential the
/// user has to fetch first (an API key), the box's title and the steps
/// that say where to get it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretAsk {
    pub prompt: String,
    /// The box's title (`abliteration.ai API key`); none: `hidden input`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// What to do to have it, a line each, shown above the prompt.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<String>,
}

impl From<&str> for SecretAsk {
    fn from(prompt: &str) -> Self {
        Self {
            prompt: prompt.to_string(),
            ..Self::default()
        }
    }
}

/// A secret on its way from the user: resolves to it, or to `None` when
/// the user gave none (Enter alone, Esc, Ctrl-C, nobody to ask).
pub type AskingSecret = Pin<Box<dyn Future<Output = Option<Secret>> + Send>>;
