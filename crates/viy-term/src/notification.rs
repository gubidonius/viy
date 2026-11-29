//! What the chat asks the desktop to show (kb d186, d199): the chat's
//! terminal UI decides when, as Codex's `chatwidget/notifications.rs`
//! does, and hands each to the sink the `viy` binary set
//! ([`crate::app::App::notifications`]), which sends it with `notify-send`
//! where there is a desktop. The words are viy's own: never a command, a
//! prompt or the chat's name, which can be the model's text.

/// One popup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Notification {
    /// A turn ended with an answer (kb d186).
    ResponseReady,
    /// A turn stopped on a box; `what` is the box's title
    /// ([`crate::question::QuestionBox::title`]), kb d199.
    ActionRequired { what: &'static str },
}

impl Notification {
    /// The popup's summary.
    pub const SUMMARY: &'static str = "viy";

    /// The popup's body.
    pub fn body(&self) -> String {
        match self {
            Self::ResponseReady => "Response ready.".to_string(),
            Self::ActionRequired { what } => format!("Action required: {what}."),
        }
    }
}

#[cfg(test)]
#[path = "notification_tests.rs"]
mod tests;
