//! The chat modes (rpctl's `modes.py`): who answers the questions a turn
//! asks.
//!
//! Shift+Tab steps to the next mode in [`MODES`] that [`Mode::cycles`] and
//! wraps around; `/mode <name>` picks any. A chat starts in CHAT_MODE
//! (default normal), and a project's config cannot start it anywhere else
//! (viy-config's layering).
//!
//! The modes never change what the approver decides: the sandbox, the
//! egress proxy, the reviewer's refusals and the quarantine work the same in
//! all of them. They only decide which of the approver's questions get
//! answered without the user: every question names its kind, and a mode
//! answers yes to the kinds in its `auto_yes` and leaves the rest. It
//! answers plain yes, never "always" or "this chat", so it saves no rule. A
//! question without a kind always waits, and with nobody to ask nothing is
//! answered yes (the engine's `attended`).
//!
//! `auto` is rpctl's `auto-yes` under viy's name; `yolo` is viy's own and
//! answers every question with a kind, those that wait in `auto` too (kb
//! d200).

use viy_protocol::Question;
use viy_protocol::QuestionKind;

/// rpctl's `modes.KINDS`, in its order.
pub const KINDS: [QuestionKind; 8] = [
    QuestionKind::Destructive,
    QuestionKind::SecretRead,
    QuestionKind::Consult,
    QuestionKind::Network,
    QuestionKind::Fetch,
    QuestionKind::ProtectedWrite,
    QuestionKind::Unsandboxed,
    QuestionKind::Remote,
];

#[derive(Debug, PartialEq, Eq)]
pub struct Mode {
    pub name: &'static str,
    /// Shown by the prompt (viy's footer); empty shows nothing.
    pub label: &'static str,
    /// One line for Shift+Tab and `/mode`.
    pub blurb: &'static str,
    pub auto_yes: &'static [QuestionKind],
    /// Also answers a question that [`Question::always_waits`]: an
    /// escalation (kb d195) or what could send data out under untrusted
    /// text (kb d196). Only yolo (kb d200).
    pub answers_waiting: bool,
    /// Shift+Tab steps into it. yolo is chosen only by name (`/mode yolo`,
    /// CHAT_MODE), so a key pressed once too often never turns it on.
    pub cycles: bool,
}

/// The modes, in carousel order. To add one, append it.
pub static MODES: [Mode; 3] = [
    Mode {
        name: "normal",
        label: "",
        blurb: "every question waits for your answer",
        auto_yes: &[],
        answers_waiting: false,
        cycles: true,
    },
    // rpctl's auto-yes, renamed on 2026-08-17 (kb d200). Writes to code that
    // runs outside the sandbox and unsandboxed commands still ask (the
    // author, 2026-07-11); internet-facing questions joined the yes list on
    // 2026-07-13, commands on /ssh servers on 2026-07-16. With untrusted text
    // in the chat, a question that could send data to a host nobody trusted
    // always waits (kb d196, `Question::always_waits`).
    Mode {
        name: "auto",
        label: "⏵⏵ auto",
        blurb: "says yes to destructive commands, env-file reads, ask_claude, network \
                commands, fetch_url and commands on /ssh servers; the client's own files \
                still ask, and so does what could send data to a host nobody trusted \
                once untrusted text is in the chat",
        auto_yes: &[
            QuestionKind::Destructive,
            QuestionKind::SecretRead,
            QuestionKind::Consult,
            QuestionKind::Network,
            QuestionKind::Fetch,
            QuestionKind::Remote,
        ],
        answers_waiting: false,
        cycles: true,
    },
    // Gregory, 2026-08-17: "an actual auto-yes mode that will actually say
    // yes to any escalation", untrusted text in the chat or not (kb d200).
    Mode {
        name: "yolo",
        label: "⏵⏵ yolo",
        blurb: "says yes to every approval question, untrusted text in the chat or not: \
                commands outside the sandbox, writes to the client's own files, and what \
                could send data to any host",
        auto_yes: &KINDS,
        answers_waiting: true,
        cycles: false,
    },
];

/// The mode a chat starts in when CHAT_MODE names none.
pub static DEFAULT: &Mode = &MODES[0];

impl Mode {
    /// Whether this mode says yes to a question of `kind`.
    pub fn answers(&self, kind: Option<QuestionKind>) -> bool {
        kind.is_some_and(|k| self.auto_yes.contains(&k))
    }

    /// Whether this mode says yes to `question`: its kind, unless the
    /// question always waits (kb d195, d196) and the mode is not yolo (kb
    /// d200).
    pub fn answers_question(&self, question: &Question) -> bool {
        (self.answers_waiting || !question.always_waits) && self.answers(question.kind)
    }

    /// rp chat's mode line: the label (or name), the blurb, the key.
    pub fn line(&self) -> String {
        let name = if self.label.is_empty() {
            self.name
        } else {
            self.label
        };
        let key = if self.cycles {
            "shift+tab to cycle"
        } else {
            "shift+tab leaves it"
        };
        format!("{name} -- {} ({key})", self.blurb)
    }
}

/// The mode called `name`, case and surrounding spaces ignored.
pub fn get(name: &str) -> Option<&'static Mode> {
    let name = name.trim().to_lowercase();
    MODES.iter().find(|m| m.name == name)
}

/// The next mode in the carousel: from yolo, which is not in it, normal.
pub fn after(mode: &Mode) -> &'static Mode {
    let i = MODES.iter().position(|m| m == mode).unwrap_or(0);
    (1..=MODES.len())
        .map(|k| &MODES[(i + k) % MODES.len()])
        .find(|m| m.cycles)
        .unwrap_or(DEFAULT)
}

/// What `/mode <name>` and a CHAT_MODE that names no mode say: the modes,
/// and what rpctl's auto-yes became (kb d200).
pub fn unknown(name: &str) -> String {
    let names: Vec<&str> = MODES.iter().map(|m| m.name).collect();
    let renamed = if name.trim().eq_ignore_ascii_case("auto-yes") {
        " (auto-yes is called auto now; yolo says yes to every question)"
    } else {
        ""
    };
    format!(
        "no mode {name}; the modes are {}{renamed}",
        names.join(", ")
    )
}

/// The modes Shift+Tab steps through, by name.
pub fn carousel() -> Vec<&'static str> {
    MODES.iter().filter(|m| m.cycles).map(|m| m.name).collect()
}

/// A kind as rp's report writes it (`secret_read` → `secret read`).
pub fn kind_words(kind: QuestionKind) -> &'static str {
    match kind {
        QuestionKind::Destructive => "destructive",
        QuestionKind::SecretRead => "secret read",
        QuestionKind::Consult => "consult",
        QuestionKind::Network => "network",
        QuestionKind::Fetch => "fetch",
        QuestionKind::ProtectedWrite => "protected write",
        QuestionKind::Unsandboxed => "unsandboxed",
        QuestionKind::Remote => "remote",
        _ => "question",
    }
}

#[cfg(test)]
#[path = "modes_tests.rs"]
mod tests;
