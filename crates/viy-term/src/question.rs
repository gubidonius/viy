//! Question boxes (ui-plan 6, flag F37): every question the engine asks is
//! a box above the input, oldest first, the rest waiting behind it.
//!
//! Type-ahead never answers. A box takes a key only while it is drawn whole,
//! reason and all, and once [`GUARD`] has passed since it was and since the
//! last key that went to the input box: keys typed before it appeared, in the
//! first 300 ms, or while the user is still typing go to the input box, and
//! each one starts the guard again, so a message being typed when a box comes
//! up cannot answer it, however long it is. A box cut short by a resize or a
//! growing draft stops taking keys, and starts its guard again once it is
//! whole. Then `y`, `n`, `a` (when "always" is offered) answer, and Enter alone
//! takes the default, which is no except where it is yes (`[Y/n]`), but only
//! with the input box empty: with a draft, Enter sends the draft. Shift+Tab at
//! the box asks for the next mode naming the question, which only the new mode
//! may answer. Ctrl-C at a box that takes keys answers no; the turn goes on,
//! and a second Ctrl-C stops it (F13).
//!
//! A pick (numbered lists: `/rewind`, `/resume`) lists its options with one
//! chosen, the default at first, marked `›` and reversed: Up, Down, Home, End
//! and a digit choose, Enter picks the one chosen, `q` or Esc picks none, with
//! the same guard, except that Up and Down choose from the moment the box is
//! drawn whole while the input box is empty (choosing answers nothing), each
//! one in the guard starting it again (kb d136).
//!
//! A secret (an abliteration.ai API key) takes hidden text: no character
//! typed is shown, nor how many. Its box says what it wants: a title with
//! a key on it, the steps to get it, the prompt, and a field that reads
//! "paste it here" while empty and a fixed row of dots once anything is in
//! it, so a paste can be seen to have landed. While it is the front box it
//! takes every key and paste, so no character of it can reach the input
//! box, and a message being sent cannot carry it to the model; keys in its
//! guard are dropped rather than given to the input box, so text typed
//! before it appeared does not become the secret. Enter sends what was
//! typed, Esc or Ctrl-C gives none.

use std::collections::VecDeque;
use std::time::Duration;

use crossterm::event::KeyCode;
use crossterm::event::KeyEvent;
use crossterm::event::KeyModifiers;
use ratatui::style::Style;
use ratatui::style::Stylize;
use ratatui::text::Line;
use ratatui::text::Span;
use tokio::time::Instant;
use viy_protocol::Answer;
use viy_protocol::Choices;
use viy_protocol::Question;
use viy_protocol::QuestionKind;
use viy_protocol::Secret;
use viy_protocol::SecretAsk;

use crate::cells::notice_style;
use crate::transcript::Cell;
use crate::wrap::text_width;
use crate::wrap::wrap_spans;

/// How long a box must have been on screen, with no key typed, before it
/// takes a key.
pub const GUARD: Duration = Duration::from_millis(300);
/// Narrower than this, a box is drawn without its frame.
const FRAMED: usize = 12;
/// A pick's options shown at once.
pub const PICK_ROWS: usize = 8;

/// A question on screen or waiting for its turn.
#[derive(Debug, Clone, PartialEq)]
pub struct QuestionBox {
    pub id: String,
    pub question: Question,
    /// Since when it has been drawn whole, without a break.
    shown: Option<Instant>,
    /// The option chosen, for a pick.
    chosen: usize,
    /// What has been typed, for a secret; `None` for a question.
    secret: Option<String>,
    /// A secret's title and the steps to get it ([`SecretAsk`]).
    heading: Option<String>,
    steps: Vec<String>,
}

impl QuestionBox {
    pub fn is_secret(&self) -> bool {
        self.secret.is_some()
    }

    /// What the box is called: `hidden input` for a secret, else its
    /// kind's label ([`kind_label`]). viy's own words, for the popup.
    pub fn title(&self) -> &'static str {
        if self.is_secret() {
            "hidden input"
        } else {
            kind_label(self.question.kind)
        }
    }

    /// What its frame says: a secret's own title, with a key, else
    /// [`Self::title`].
    fn frame_title(&self) -> String {
        match &self.heading {
            Some(heading) if self.is_secret() => format!("🔑 {heading}"),
            _ => self.title().to_string(),
        }
    }
}

/// What a box made of a key.
#[derive(Debug, Clone, PartialEq)]
pub enum Taken {
    /// The front question is answered; it has left the queue.
    Answered {
        question: QuestionBox,
        answer: Answer,
    },
    /// Shift+Tab at the front question.
    CycleMode { question_id: String },
    /// Another option of the front pick was chosen.
    Chose,
    /// The front secret is sent (`None`: the user gave none); it has left
    /// the queue.
    Secret {
        question: QuestionBox,
        secret: Option<Secret>,
    },
    /// The front secret took the key (or dropped it, in its guard).
    Typed,
}

/// The questions asked and not yet answered, oldest first.
#[derive(Debug, Default)]
pub struct Questions {
    queue: VecDeque<QuestionBox>,
    /// When a key or a paste last went to the input box.
    typed: Option<Instant>,
}

impl Questions {
    pub fn push(&mut self, id: String, question: Question) {
        let chosen = match question.default {
            Answer::Pick(n) => n as usize,
            _ => 0,
        };
        self.queue.push_back(QuestionBox {
            id,
            question,
            shown: None,
            chosen,
            secret: None,
            heading: None,
            steps: Vec::new(),
        });
    }

    /// A request for hidden text: `ask`'s prompt, title and steps.
    pub fn push_secret(&mut self, id: String, ask: SecretAsk) {
        self.queue.push_back(QuestionBox {
            id,
            question: Question::yes_no(None, ask.prompt),
            shown: None,
            chosen: 0,
            secret: Some(String::new()),
            heading: ask.title,
            steps: ask.steps,
        });
    }

    /// A paste while the front box is a secret goes into it; `false` when
    /// it is not one and the paste is the input box's.
    pub fn paste(&mut self, text: &str, now: Instant) -> bool {
        let armed = self.armed(now);
        let Some(typed) = self.queue.front_mut().and_then(|b| b.secret.as_mut()) else {
            return false;
        };
        if armed {
            typed.extend(text.chars().filter(|c| !c.is_control()));
        }
        true
    }

    /// Takes question `id` away: the engine no longer waits for it.
    pub fn resolve(&mut self, id: &str) -> Option<QuestionBox> {
        let i = self.queue.iter().position(|b| b.id == id)?;
        self.queue.remove(i)
    }

    pub fn front(&self) -> Option<&QuestionBox> {
        self.queue.front()
    }

    /// Questions behind the one shown.
    pub fn waiting(&self) -> usize {
        self.queue.len().saturating_sub(1)
    }

    /// A key or a paste went to the input box at `now`.
    pub fn typed(&mut self, now: Instant) {
        self.typed = Some(now);
    }

    /// The front box was drawn at `now`, `whole` or cut short.
    pub fn drawn(&mut self, now: Instant, whole: bool) {
        if let Some(front) = self.queue.front_mut() {
            if whole {
                front.shown.get_or_insert(now);
            } else {
                front.shown = None;
            }
        }
    }

    /// When the front box starts taking keys, while it is drawn whole.
    pub fn armed_at(&self) -> Option<Instant> {
        let shown = self.queue.front()?.shown?;
        Some(self.typed.map_or(shown, |t| t.max(shown)) + GUARD)
    }

    pub fn armed(&self, now: Instant) -> bool {
        self.armed_at().is_some_and(|at| now >= at)
    }

    /// Offers the key pressed at `now` to the front box; `None` leaves it
    /// to the rest of the app. `draft`: the input box holds text, which
    /// Enter sends rather than answering.
    pub fn key(&mut self, key: KeyEvent, now: Instant, draft: bool) -> Option<Taken> {
        if self.queue.front().is_some_and(QuestionBox::is_secret) {
            return self.secret_key(key, now);
        }
        // Moving through a pick answers nothing, so Up and Down choose as
        // soon as it is drawn whole, in the guard too, while the input box
        // is empty; pressed quickly one after another they would otherwise
        // all go to the input box. One pressed in the guard starts it
        // again, so an Enter typed right behind it picks nothing; once the
        // box is armed they choose as before (kb d136).
        if let Some(front) = self.queue.front()
            && front.question.choices == Choices::Pick
            && front.shown.is_some()
            && !self.armed(now)
            && !draft
            && key.modifiers.is_empty()
            && matches!(key.code, KeyCode::Up | KeyCode::Down)
        {
            self.typed(now);
            return self.pick_key(key, draft);
        }
        if !self.armed(now) {
            return None;
        }
        let front = self.queue.front()?;
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let cancels = front.question.choices == Choices::YesNoCancel;
        if key.code == KeyCode::Char('c') && ctrl {
            return self.answer(if cancels { Answer::Cancel } else { Answer::No });
        }
        if ctrl || key.modifiers.contains(KeyModifiers::ALT) {
            return None;
        }
        let question = &front.question;
        if question.choices == Choices::Pick {
            return self.pick_key(key, draft);
        }
        let answer = match key.code {
            KeyCode::Char('y' | 'Y') => Answer::Yes,
            KeyCode::Char('n' | 'N') => Answer::No,
            KeyCode::Char('a' | 'A') if question.choices == Choices::YesNoAlways => Answer::Always,
            // The widest yes: never from a key typed into a draft.
            KeyCode::Char('c' | 'C') if question.this_chat && !draft => Answer::ThisChat,
            KeyCode::Char('q' | 'Q') | KeyCode::Esc if cancels => Answer::Cancel,
            KeyCode::Enter if key.modifiers.is_empty() && !draft => question.default,
            KeyCode::BackTab => {
                // The guard starts again: a second press, or a held key,
                // only changes the mode, so two quick presses from normal
                // never answer a box by landing in yolo (kb d200).
                let question_id = front.id.clone();
                self.typed(now);
                return Some(Taken::CycleMode { question_id });
            }
            _ => return None,
        };
        self.answer(answer)
    }

    fn pick_key(&mut self, key: KeyEvent, draft: bool) -> Option<Taken> {
        let front = self.queue.front_mut()?;
        let last = front.question.options.len().saturating_sub(1);
        let chosen = match key.code {
            KeyCode::Up => front.chosen.saturating_sub(1),
            KeyCode::Down => (front.chosen + 1).min(last),
            KeyCode::Home => 0,
            KeyCode::End => last,
            KeyCode::Char(c @ '1'..='9') => {
                let n = c as usize - '1' as usize;
                if n > last {
                    return None;
                }
                n
            }
            KeyCode::Enter if key.modifiers.is_empty() && !draft => {
                let n = u32::try_from(front.chosen).unwrap_or(u32::MAX);
                return self.answer(Answer::Pick(n));
            }
            KeyCode::Char('q' | 'Q') | KeyCode::Esc => return self.answer(Answer::No),
            _ => return None,
        };
        front.chosen = chosen;
        Some(Taken::Chose)
    }

    /// A key at the front secret: every one is taken.
    fn secret_key(&mut self, key: KeyEvent, now: Instant) -> Option<Taken> {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let give = |q: &mut Self, sent: bool| {
            let mut question = q.queue.pop_front()?;
            let typed = question.secret.take().unwrap_or_default();
            question.secret = Some(String::new());
            let secret = (sent && !typed.is_empty()).then(|| Secret::new(typed));
            Some(Taken::Secret { question, secret })
        };
        if key.code == KeyCode::Esc || key.code == KeyCode::Char('c') && ctrl {
            return give(self, false);
        }
        if !self.armed(now) {
            return Some(Taken::Typed);
        }
        let typed = self.queue.front_mut()?.secret.as_mut()?;
        match key.code {
            KeyCode::Enter if !ctrl => return give(self, true),
            KeyCode::Backspace => {
                typed.pop();
            }
            KeyCode::Char(c) if !ctrl && !key.modifiers.contains(KeyModifiers::ALT) => {
                typed.push(c);
            }
            _ => {}
        }
        Some(Taken::Typed)
    }

    fn answer(&mut self, answer: Answer) -> Option<Taken> {
        let question = self.queue.pop_front()?;
        Some(Taken::Answered { question, answer })
    }

    /// The front box in at most `max_rows` rows of `width`, and whether
    /// all of it is there. A box that does not fit shows the question's
    /// last rows and says so, and takes no key until it fits.
    pub fn rows(&self, width: usize, max_rows: usize, now: Instant) -> (Vec<Line<'static>>, bool) {
        let Some(front) = self.queue.front() else {
            return (Vec::new(), true);
        };
        let mut framed = width >= FRAMED;
        let inner = |framed: bool| if framed { width - 4 } else { width.max(1) };
        let content = |framed: bool| {
            let inner = inner(framed);
            let mut rows: Vec<(Line<'static>, usize)> = Vec::new();
            for notice in &front.question.reason {
                let style = notice_style(notice.level);
                for line in notice.message.split('\n') {
                    rows.extend(wrapped(&[Span::styled(line.to_string(), style)], inner));
                }
            }
            if front.is_secret() {
                for step in &front.steps {
                    rows.extend(wrapped(&[Span::raw(step.clone())], inner));
                }
                rows.extend(wrapped(&secret_prompt(&front.question), inner));
                let typed = front.secret.as_deref().is_some_and(|t| !t.is_empty());
                rows.extend(wrapped(&secret_field(typed), inner));
                rows.extend(wrapped(&secret_keys(self.armed(now)), inner));
                return rows;
            }
            rows.extend(wrapped(&prompt_spans(&front.question), inner));
            if front.question.choices == Choices::Pick {
                rows.extend(front.option_rows(inner));
            }
            rows.extend(wrapped(
                &keys_spans(&front.question, self.armed(now), front.shown.is_some()),
                inner,
            ));
            rows
        };
        let mut rows = content(framed);
        if framed && rows.len() + 2 > max_rows {
            framed = false;
            rows = content(false);
        }
        let whole = rows.len() + if framed { 2 } else { 0 } <= max_rows;
        if !whole {
            let short = wrapped(
                &[Span::styled(
                    "too little room for this question: make the terminal taller",
                    Style::new().yellow(),
                )],
                inner(false),
            );
            let keep = max_rows.saturating_sub(short.len());
            rows.drain(..rows.len().saturating_sub(keep));
            rows.extend(short);
            rows.truncate(max_rows);
        }
        if !framed {
            return (rows.into_iter().map(|(line, _)| line).collect(), whole);
        }
        let border = Style::new().yellow();
        let inner = inner(true);
        let mut out = vec![top_border(&front.frame_title(), width, border)];
        for (line, used) in rows {
            let mut spans = vec![Span::styled("│ ", border)];
            spans.extend(line.spans);
            spans.push(Span::raw(" ".repeat(inner.saturating_sub(used))));
            spans.push(Span::styled(" │", border));
            out.push(Line::from(spans));
        }
        out.push(Line::from(Span::styled(
            format!("└{}┘", "─".repeat(width - 2)),
            border,
        )));
        (out, whole)
    }
}

impl QuestionBox {
    /// A pick's options in view, the chosen one marked `›` and reversed,
    /// as Codex's selection lists mark theirs: the window follows it.
    fn option_rows(&self, width: usize) -> Vec<(Line<'static>, usize)> {
        let options = &self.question.options;
        let first = self
            .chosen
            .saturating_sub(PICK_ROWS - 1)
            .min(options.len().saturating_sub(PICK_ROWS));
        options
            .iter()
            .enumerate()
            .skip(first)
            .take(PICK_ROWS)
            .map(|(i, option)| {
                let chosen = i == self.chosen;
                let mark = if chosen { '›' } else { ' ' };
                let row = format!("{mark}{:>3}. {}", i + 1, option.replace('\n', " "));
                let style = if chosen {
                    Style::new().cyan().reversed()
                } else {
                    Style::new()
                };
                let mut cut = wrapped(&[Span::styled(row, style)], width);
                cut.swap_remove(0)
            })
            .collect()
    }

    /// What the transcript keeps once the box is gone: the reason and the
    /// question as left on screen, with the answer after it, or nothing after
    /// it when nobody answered. The question as the mode answered it: `y
    /// (auto)` after it.
    pub fn cell_by(&self, answer: Answer, mode: &str) -> Cell {
        self.cell_with(Some(answer), Some(mode))
    }

    pub fn cell(&self, answer: Option<Answer>) -> Cell {
        self.cell_with(answer, None)
    }

    /// A secret's line in the transcript: its prompt and whether one was
    /// given, never any of it.
    pub fn secret_cell(&self, given: bool) -> Cell {
        let mut spans = secret_prompt(&self.question);
        spans.push(Span::styled(
            if given { " (given)" } else { " (none given)" },
            Style::new().dim(),
        ));
        Cell::lines(vec![Line::from(spans)])
    }

    fn cell_with(&self, answer: Option<Answer>, mode: Option<&str>) -> Cell {
        let mut lines: Vec<Line<'static>> = Vec::new();
        for notice in &self.question.reason {
            let style = notice_style(notice.level);
            lines.extend(
                notice
                    .message
                    .split('\n')
                    .map(|l| Line::from(Span::styled(l.to_string(), style))),
            );
        }
        let mut spans = prompt_spans(&self.question);
        if let Some(answer) = answer {
            spans.push(Span::raw(format!(" {}", answer_word(answer))));
        }
        if let Some(mode) = mode {
            spans.push(Span::styled(format!(" ({mode})"), Style::new().dim()));
        }
        lines.push(Line::from(spans));
        Cell::lines(lines)
    }
}

/// What the box is titled with, by the question's kind.
pub fn kind_label(kind: Option<QuestionKind>) -> &'static str {
    match kind {
        Some(QuestionKind::Destructive) => "destructive command",
        Some(QuestionKind::SecretRead) => "env-file read",
        Some(QuestionKind::Consult) => "ask_claude",
        Some(QuestionKind::Network) => "network access",
        Some(QuestionKind::Fetch) => "fetch_url",
        Some(QuestionKind::ProtectedWrite) => "protected write",
        Some(QuestionKind::Unsandboxed) => "unsandboxed command",
        Some(QuestionKind::Remote) => "ssh command",
        Some(_) | None => "question",
    }
}

/// What a typed answer shows as: `y`, `n`, `a`, a pick's number.
pub fn answer_word(answer: Answer) -> String {
    match answer {
        Answer::Yes => "y".into(),
        Answer::No => "n".into(),
        Answer::Always => "a".into(),
        Answer::ThisChat => "c".into(),
        Answer::Cancel => "q".into(),
        Answer::Pick(n) => (u64::from(n) + 1).to_string(),
    }
}

/// The question as asked: the prompt and its choices, in yellow.
fn prompt_spans(question: &Question) -> Vec<Span<'static>> {
    vec![Span::styled(
        format!("{} {}", question.prompt, question.hint()),
        Style::new().yellow(),
    )]
}

/// A secret's prompt, in yellow, without a yes-or-no hint.
fn secret_prompt(question: &Question) -> Vec<Span<'static>> {
    vec![Span::styled(question.prompt.clone(), Style::new().yellow())]
}

/// A secret's field: where to paste while it is empty, then the same row
/// of dots however much is in it, so neither a character nor the length
/// shows.
fn secret_field(typed: bool) -> Vec<Span<'static>> {
    let mut spans = vec![Span::raw("› ").cyan()];
    if typed {
        spans.push(Span::raw("••••••••").bold());
        spans.push(Span::raw("  ✓ ").green());
        spans.push(Span::raw("hidden").dim());
    } else {
        spans.push(Span::raw("paste it here (Ctrl+V)").dim().italic());
    }
    spans
}

/// What a secret's box takes, dim until it takes keys.
fn secret_keys(armed: bool) -> Vec<Span<'static>> {
    let mut spans = vec![
        Span::raw("[Enter]").cyan(),
        Span::raw(" send   "),
        Span::raw("[Esc]").cyan(),
        Span::raw(" give none"),
    ];
    if !armed {
        for span in &mut spans {
            span.style = Style::new().dim();
        }
    }
    spans
}

/// The keys the box takes, dim until it takes them.
/// The keys' hints, dim until the box takes them; a pick's arrows work
/// as soon as it is drawn whole (`shown`), so theirs is not dimmed.
fn keys_spans(question: &Question, armed: bool, shown: bool) -> Vec<Span<'static>> {
    let mark = |default: bool| if default { " (default)" } else { "" };
    let mut keys: Vec<(&str, String)> = if question.choices == Choices::Pick {
        vec![
            ("↑↓", "choose".into()),
            ("Enter", "pick".into()),
            ("q", "cancel".into()),
        ]
    } else {
        vec![
            ("y", format!("yes{}", mark(question.default == Answer::Yes))),
            ("n", format!("no{}", mark(question.default == Answer::No))),
        ]
    };
    if question.choices == Choices::YesNoAlways {
        keys.push((
            "a",
            format!("always{}", mark(question.default == Answer::Always)),
        ));
    }
    if question.this_chat {
        keys.push(("c", "this chat".into()));
    }
    if question.choices == Choices::YesNoCancel {
        keys.push(("q", "cancel".into()));
    }
    if question.kind.is_some() {
        keys.push(("⇧Tab", "mode".into()));
    }
    let mut spans = Vec::new();
    for (i, (key, what)) in keys.into_iter().enumerate() {
        if i > 0 {
            spans.push(Span::raw("   "));
        }
        let live = armed || (shown && key == "↑↓");
        let (key, what) = (
            Span::raw(format!("[{key}]")).cyan(),
            Span::raw(format!(" {what}")),
        );
        if live {
            spans.extend([key, what]);
        } else {
            spans.extend([
                key.style(Style::new().dim()),
                what.style(Style::new().dim()),
            ]);
        }
    }
    if !armed {
        // The gaps dim with the keys around them.
        for span in &mut spans {
            if span.content.trim().is_empty() {
                span.style = Style::new().dim();
            }
        }
    }
    spans
}

/// `spans` word-wrapped to `width`, each row with the cells it takes.
pub(crate) fn wrapped(spans: &[Span<'_>], width: usize) -> Vec<(Line<'static>, usize)> {
    wrap_spans(spans, width)
        .into_iter()
        .map(|row| (Line::from(row.spans), row.width))
        .collect()
}

/// `┌ title ───┐` across `width`; the title is cut to fit.
pub(crate) fn top_border(title: &str, width: usize, style: Style) -> Line<'static> {
    let room = width - 4;
    let title: String = if text_width(title) + 2 > room {
        title.chars().take(room.saturating_sub(2)).collect()
    } else {
        title.to_string()
    };
    let rest = width - 4 - text_width(&title);
    Line::from(Span::styled(
        format!("┌ {title} {}┐", "─".repeat(rest)),
        style,
    ))
}

#[cfg(test)]
#[path = "question_tests.rs"]
mod tests;
