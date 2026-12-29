use serde::Deserialize;
use serde::Serialize;

use crate::Answer;
use crate::ImageInput;
use crate::Secret;

/// One request from the UI, with the id its events will carry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Submission {
    pub id: String,
    pub op: Op,
}

/// What the UI asks the engine to do.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[non_exhaustive]
pub enum Op {
    /// A line entered at the prompt: starts a turn, or waits for the one
    /// running to end. `images`: what the input box held with it, in the
    /// order of the line's `[Image #N]` placeholders (kb d191).
    UserTurn {
        text: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        images: Vec<ImageInput>,
    },
    /// A slash command, `/` included; the engine answers with
    /// [`crate::EventMsg::CommandComplete`] once it has run.
    Command { text: String },
    /// `!command` and `!!command` typed at the prompt (kb d149): run in the
    /// workspace outside the sandbox, as Codex's `RunUserShellCommand`. The
    /// engine frames it as a tool call: [`crate::EventMsg::ToolCallBegin`]
    /// with the tool `!` or `!!`, then its [`crate::EventMsg::ToolCallEnd`].
    /// `model_sees`: the output goes to the model with the next message
    /// (`!`); otherwise only the user sees it (`!!`). Only the terminal UI
    /// sends it, and only for a `!` typed into an empty input box: never
    /// `viy exec`, `viy dev drive`, a paste, a recalled message or text the
    /// engine put in the box.
    Shell { command: String, model_sees: bool },
    /// Stop the running turn (Ctrl-C); the engine answers with
    /// [`crate::EventMsg::TurnAborted`].
    Interrupt,
    /// The user's answer to the [`crate::EventMsg::QuestionRequest`] with
    /// this `id`.
    QuestionAnswer { id: String, answer: Answer },
    /// The user's answer to the [`crate::EventMsg::SecretRequest`] with
    /// this `id`; `None`: they gave none.
    SecretAnswer { id: String, secret: Option<Secret> },
    /// Shift+Tab: the next chat mode; the engine answers with
    /// [`crate::EventMsg::ModeChanged`]. `question` is the question Shift+Tab
    /// was pressed at, which the new mode answers if it answers its kind; a
    /// question the user was not looking at is never answered this way.
    CycleMode { question: Option<String> },
    /// Alt+E: rewrite the draft `text` so it says what the user means, as
    /// the chat's own model reads it from the whole chat. Nothing of it
    /// reaches the history; the engine answers with
    /// [`crate::EventMsg::PromptEnhanced`] naming `request_id`, and the
    /// rewrite is a message only once the user sends it.
    ///
    /// With `rethink`, Alt+R: think the draft over instead, the idea and not
    /// the wording, and answer with [`crate::EnhanceOutcome::Advice`]. The
    /// draft may be empty: what to ask next.
    EnhancePrompt {
        request_id: u64,
        text: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        rethink: bool,
    },
    /// Stop that request if it is still going: Esc, or the draft was edited
    /// or sent. Unlike [`Op::Interrupt`] it stops nothing else.
    CancelEnhance { request_id: u64 },
    /// `viy resume` and `viy fork` (kb d083): go on in saved chat `id`, or
    /// without one in the chat picked from the saved chats, as Codex's
    /// resume picker; in a copy of it with `fork`. `all`: every project's
    /// chats in the pick; `include_exec`: the one-shot chats of `viy exec`
    /// too. The engine answers with [`crate::EventMsg::CommandComplete`]
    /// for `/resume`.
    OpenSession {
        id: Option<String>,
        all: bool,
        include_exec: bool,
        fork: bool,
    },
    /// Leave the chat; the engine answers with
    /// [`crate::EventMsg::ShutdownComplete`].
    Shutdown,
}
