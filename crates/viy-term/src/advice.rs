//! The second look (Alt+R): what the model makes of the draft, in a box
//! above the input, with the messages the user could send instead. Up and
//! Down choose one, which shows its reason and its text; Enter puts it in
//! the input box, where it is read and sent like anything typed; Esc closes
//! the box, and Alt+R at the same draft opens it again.
//!
//! It asks nothing and holds nothing up: keys other than those go to the
//! input box, and Enter is the user's own once they edited the draft. As a
//! question box, it takes an Enter only once it has been on screen for
//! [`GUARD`], so one meant for the draft never picks.

use ratatui::style::Style;
use ratatui::style::Stylize;
use ratatui::text::Line;
use ratatui::text::Span;
use tokio::time::Instant;
use viy_protocol::Suggestion;

use crate::question::GUARD;
use crate::question::top_border;
use crate::question::wrapped;

const TITLE: &str = "second look";
/// The columns before an option's reason and text.
const INDENT: usize = 5;
/// Narrower than this, the box is drawn without its frame.
const FRAMED: usize = 24;

type Row = (Line<'static>, usize);

#[derive(Debug)]
pub struct Advice {
    /// The input box's text it was asked for.
    pub draft: String,
    verdict: String,
    options: Vec<Suggestion>,
    chosen: usize,
    pub open: bool,
    /// The input box's text as last seen, and whether Enter picks: the list
    /// was touched after that text.
    seen: String,
    listing: bool,
    /// Since when it has been on screen.
    shown: Option<Instant>,
}

impl Advice {
    pub fn new(draft: String, verdict: String, options: Vec<Suggestion>) -> Self {
        Self {
            seen: draft.clone(),
            draft,
            verdict,
            options,
            chosen: 0,
            open: true,
            listing: true,
            shown: None,
        }
    }

    pub fn reopen(&mut self) {
        self.open = true;
        self.seen.clone_from(&self.draft);
        self.listing = true;
        self.shown = None;
    }

    /// The input box holds `text`: once edited, Enter sends that.
    pub fn see(&mut self, text: &str) {
        if self.seen != text {
            self.seen = text.to_string();
            self.listing = false;
        }
    }

    pub fn close(&mut self) {
        self.open = false;
        self.shown = None;
    }

    /// Chooses the option above (`up`) or below; `false` with none to choose.
    pub fn choose(&mut self, up: bool) -> bool {
        if self.options.is_empty() {
            return false;
        }
        self.listing = true;
        self.chosen = if up {
            self.chosen.saturating_sub(1)
        } else {
            (self.chosen + 1).min(self.options.len() - 1)
        };
        true
    }

    /// The text Enter puts in the input box at `now`, if it does.
    pub fn pick(&self, now: Instant) -> Option<&str> {
        let armed = self.shown.is_some_and(|shown| now >= shown + GUARD);
        let option = self.options.get(self.chosen)?;
        (self.open && self.listing && armed).then_some(option.text.as_str())
    }

    /// It was drawn at `now`, or something stood in its place.
    pub fn drawn(&mut self, now: Instant, visible: bool) {
        if visible {
            self.shown.get_or_insert(now);
        } else {
            self.shown = None;
        }
    }

    /// The box in at most `max_rows` rows of `width`. Where they do not
    /// hold all of it, the chosen option's text gives way first (picking
    /// shows it whole), then its reason, then the verdict's end.
    pub fn rows(&self, width: usize, max_rows: usize) -> Vec<Line<'static>> {
        let least = self.options.len() + 2;
        let framed = width >= FRAMED && max_rows >= least + 2;
        let inner = if framed { width - 4 } else { width.max(1) };
        let mut room = max_rows.saturating_sub(self.options.len() + 1 + if framed { 2 } else { 0 });
        let mut take = |mut rows: Vec<Row>| {
            if rows.len() > room {
                rows.truncate(room);
                if let Some((line, used)) = rows.last_mut() {
                    let cut = *used >= inner.saturating_sub(1);
                    line.spans.push(Span::raw(if cut { "" } else { " …" }));
                    *used += if cut { 0 } else { 2 };
                }
            }
            room -= rows.len();
            rows
        };
        let verdict = take(wrapped(&[Span::raw(self.verdict.clone())], inner));
        let option = self.options.get(self.chosen);
        let under = |text: &str, style: Style, mark: &str| -> Vec<Row> {
            let mut rows = Vec::new();
            for line in text.lines() {
                let line = [Span::styled(line.to_string(), style)];
                for (row, used) in wrapped(&line, inner.saturating_sub(INDENT + 2)) {
                    let mark = if rows.is_empty() { mark } else { "  " };
                    let mut spans = vec![
                        Span::raw(" ".repeat(INDENT)),
                        Span::raw(mark.to_string()).cyan(),
                    ];
                    spans.extend(row.spans);
                    rows.push((Line::from(spans), used + INDENT + 2));
                }
            }
            rows
        };
        let why = take(option.map_or_else(Vec::new, |o| under(&o.why, Style::new().dim(), "  ")));
        let text = take(option.map_or_else(Vec::new, |o| under(&o.text, Style::new(), "› ")));

        let mut rows = verdict;
        let mut detail = Some(why.into_iter().chain(text));
        for (i, option) in self.options.iter().enumerate() {
            let chosen = i == self.chosen;
            let (mark, style) = if chosen {
                ('›', Style::new().cyan().reversed())
            } else {
                (' ', Style::new())
            };
            let title = Span::styled(format!("{mark} {}. {}", i + 1, option.title), style);
            rows.push(wrapped(&[title], inner).swap_remove(0));
            if chosen {
                rows.extend(detail.take().into_iter().flatten());
            }
        }
        rows.push(wrapped(&self.keys(), inner).swap_remove(0));
        if !framed {
            rows.truncate(max_rows);
            return rows.into_iter().map(|(line, _)| line).collect();
        }
        let border = Style::new().cyan();
        let mut out = vec![top_border(TITLE, width, border)];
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
        out
    }

    fn keys(&self) -> Vec<Span<'static>> {
        let enter = if self.listing && !self.options.is_empty() {
            "use it"
        } else {
            "send yours"
        };
        let mut keys = vec![("Enter", enter), ("Esc", "close")];
        if !self.options.is_empty() {
            keys.insert(0, ("↑↓", "choose"));
        }
        let mut spans = Vec::new();
        for (i, (key, what)) in keys.into_iter().enumerate() {
            if i > 0 {
                spans.push(Span::raw("   "));
            }
            spans.push(Span::raw(format!("[{key}]")).cyan());
            spans.push(Span::raw(format!(" {what}")).dim());
        }
        spans
    }
}

#[cfg(test)]
#[path = "advice_tests.rs"]
mod tests;
