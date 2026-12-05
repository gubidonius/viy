use pretty_assertions::assert_eq;

use super::*;

fn text(line: &Line<'_>) -> String {
    line.spans.iter().map(|s| s.content.as_ref()).collect()
}

#[test]
fn the_message_on_one_line_behind_its_gutter() {
    let line = line("Second café\nquestion", 30).unwrap();
    assert_eq!(text(&line), "you › Second café question");
    assert_eq!(line.spans[0], YOU.cyan().bold());
}

#[test]
fn whitespace_runs_are_one_space() {
    let line = line("  one\t two\r\n\n  three  ", 40).unwrap();
    assert_eq!(text(&line), "you › one two three");
}

#[test]
fn cut_by_display_width_with_controls_drawn_visible() {
    for width in 16..40 {
        let line = line("\x1b[31m界 café\r\nnext question", width).unwrap();
        assert!(line.width() < width, "{width}: {}", text(&line));
    }
    assert_eq!(
        text(&line("\x1b[31m界 café\r\nnext question", 18).unwrap()),
        "you › ␛[31m界 ca…"
    );
    assert_eq!(
        text(&line("\x1b[31m界 café\r\nnext question", 40).unwrap()),
        "you › ␛[31m界 café next question"
    );
}

#[test]
fn a_wide_char_that_does_not_fit_goes_whole() {
    // 11 cells for the text: `abcdefghi` and `…`, never half of `界`.
    assert_eq!(
        text(&line("abcdefghi界界", 18).unwrap()),
        "you › abcdefghi…"
    );
}

#[test]
fn only_the_first_512_chars_are_looked_at() {
    let message = "a ".repeat(100_000);
    let line = line(&message, 2_000).unwrap();
    let shown = text(&line);
    assert!(shown.ends_with('…'), "{shown}");
    assert_eq!(shown.matches('a').count(), 256);
}

#[test]
fn whitespace_past_the_first_512_chars_is_not_a_cut() {
    let message = format!("fix this{}", " \n".repeat(600));
    assert_eq!(text(&line(&message, 40).unwrap()), "you › fix this");
    let message = format!("fix this{}more", " ".repeat(600));
    assert_eq!(text(&line(&message, 40).unwrap()), "you › fix this…");
}

#[test]
fn whitespace_alone_or_no_room_shows_nothing() {
    assert!(!shows(" \n\t "));
    assert_eq!(line(" \n\t ", 40), None);
    assert_eq!(line("", 40), None);
    assert_eq!(line("question", 8), None);
    assert!(line("question", 9).is_some());
}

#[test]
fn an_image_placeholder_is_text() {
    assert_eq!(
        text(&line("[Image #1] what is this", 40).unwrap()),
        "you › [Image #1] what is this"
    );
}
