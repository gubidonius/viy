//! The pinned prompt (kb d203, ui-plan 3; Codex's
//! `transcript_view/prompt_header.rs`): once a message's `you › ` row is
//! off the screen, the transcript's top row shows the message on one line,
//! the way its first row draws it. The row is never transcript text, so a
//! selection or a copy never takes it.

use ratatui::style::Stylize;
use ratatui::text::Line;
use ratatui::text::Span;

use crate::cells::YOU;
use crate::wrap::text_width;
use crate::wrap::wrap_rows;

/// Chars of a message looked at: a pasted message can be megabytes long
/// (Codex's bound).
const LOOKED_AT: usize = 512;
/// What ends a message cut short.
const CUT: &str = "…";

/// Whether `text` has anything a pinned row would show: a message of
/// whitespace alone is passed over (Codex's `has_visible_content`).
pub fn shows(text: &str) -> bool {
    text.chars().take(LOOKED_AT).any(|c| !c.is_whitespace())
}

/// The pinned row for a message, at most `width - 1` cells wide (Codex's):
/// `you › ` and its first [`LOOKED_AT`] chars with each run of whitespace,
/// newlines too, as one space, drawn through the sanitizer as the
/// transcript draws it (ui-plan 7) and cut with `…`, which only text that
/// shows earns. `None` for a message that shows nothing, or a width with no
/// room for a char after the gutter. The transcript makes it once per
/// width, with the message's rows, not every frame: a pasted message is
/// read to its end here.
pub fn line(text: &str, width: usize) -> Option<Line<'static>> {
    if !shows(text) {
        return None;
    }
    let head: String = text.chars().take(LOOKED_AT).collect();
    let joined = head.split_whitespace().collect::<Vec<_>>().join(" ");
    let room = width.saturating_sub(1 + text_width(YOU));
    if room < 2 {
        return None;
    }
    let whole = Line::from(joined);
    // Past what was looked at, only something that shows was cut.
    let cut = text.chars().skip(LOOKED_AT).any(|c| !c.is_whitespace());
    let rows = wrap_rows(&whole, room);
    let mut row = if rows.len() > 1 || cut {
        let mut row = wrap_rows(&whole, room - 1).swap_remove(0).0;
        row.spans.push(Span::raw(CUT));
        row
    } else {
        rows.into_iter()
            .next()
            .map(|(row, _)| row)
            .unwrap_or_default()
    };
    row.spans.insert(0, YOU.cyan().bold());
    Some(row)
}

#[cfg(test)]
#[path = "pinned_tests.rs"]
mod tests;
