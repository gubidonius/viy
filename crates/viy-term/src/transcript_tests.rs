use pretty_assertions::assert_eq;

use super::*;

fn cell(text: &str) -> Cell {
    Cell::lines(
        text.split('\n')
            .map(|l| Line::from(l.to_string()))
            .collect(),
    )
}

fn numbered(n: usize) -> Vec<Cell> {
    (1..=n).map(|i| cell(&format!("line {i}"))).collect()
}

/// The rows `view` draws for `cells` in a `width` x `height` area.
fn draw(view: &mut TranscriptView, cells: &[Cell], width: u16, height: u16) -> Vec<String> {
    let area = Rect::new(0, 0, width, height);
    let mut buf = Buffer::empty(area);
    view.render(cells, area, &mut buf);
    (0..height)
        .map(|y| {
            (0..width)
                .map(|x| buf[(x, y)].symbol())
                .collect::<String>()
                .trim_end()
                .to_string()
        })
        .collect()
}

#[test]
fn a_short_transcript_sits_at_the_bottom() {
    let mut view = TranscriptView::default();
    assert_eq!(
        draw(&mut view, &[cell("one\ntwo")], 10, 4),
        ["", "", "one", "two"]
    );
}

#[test]
fn it_follows_the_end_as_rows_arrive() {
    let mut view = TranscriptView::default();
    let mut cells = numbered(5);
    assert_eq!(
        draw(&mut view, &cells, 10, 3),
        ["line 3", "line 4", "line 5"]
    );
    cells.push(cell("line 6"));
    assert_eq!(
        draw(&mut view, &cells, 10, 3),
        ["line 4", "line 5", "line 6"]
    );
    assert!(view.is_following());
    assert_eq!(view.rows_below(), 0);
}

#[test]
fn scrolled_back_it_holds_still_while_rows_arrive() {
    let mut view = TranscriptView::default();
    let mut cells = numbered(10);
    draw(&mut view, &cells, 10, 3);
    view.scroll_up(4);
    assert_eq!(
        draw(&mut view, &cells, 10, 3),
        ["line 4", "line 5", "line 6"]
    );
    assert_eq!(view.rows_below(), 4);
    cells.extend(numbered(2));
    assert_eq!(
        draw(&mut view, &cells, 10, 3),
        ["line 4", "line 5", "line 6"]
    );
    assert_eq!(view.rows_below(), 6);
    assert!(!view.is_following());
}

#[test]
fn scrolling_down_to_the_end_follows_again() {
    let mut view = TranscriptView::default();
    let mut cells = numbered(10);
    draw(&mut view, &cells, 10, 3);
    view.scroll_up(5);
    draw(&mut view, &cells, 10, 3);
    view.scroll_down(2);
    assert_eq!(
        draw(&mut view, &cells, 10, 3),
        ["line 5", "line 6", "line 7"]
    );
    view.scroll_down(10);
    assert!(view.is_following());
    cells.push(cell("line 11"));
    assert_eq!(
        draw(&mut view, &cells, 10, 3),
        ["line 9", "line 10", "line 11"]
    );
}

#[test]
fn home_and_end() {
    let mut view = TranscriptView::default();
    let cells = numbered(10);
    draw(&mut view, &cells, 10, 3);
    view.home();
    assert_eq!(
        draw(&mut view, &cells, 10, 3),
        ["line 1", "line 2", "line 3"]
    );
    view.scroll_up(1);
    assert_eq!(draw(&mut view, &cells, 10, 3)[0], "line 1");
    view.end();
    assert_eq!(
        draw(&mut view, &cells, 10, 3),
        ["line 8", "line 9", "line 10"]
    );
}

#[test]
fn nothing_scrolls_when_everything_fits() {
    let mut view = TranscriptView::default();
    let cells = numbered(2);
    draw(&mut view, &cells, 10, 3);
    view.scroll_up(1);
    view.home();
    assert!(view.is_following());
}

#[test]
fn long_lines_wrap_at_the_width() {
    let mut view = TranscriptView::default();
    assert_eq!(
        draw(&mut view, &[cell("abcdefghij")], 4, 3),
        ["abcd", "efgh", "ij"]
    );
}

#[test]
fn a_resize_rewraps_and_keeps_the_text_at_the_top() {
    let mut view = TranscriptView::default();
    let cells = vec![
        cell("first"),
        cell("aaaa bbbb cccc dddd eeee"),
        cell("last one"),
        cell("tail 1"),
        cell("tail 2"),
        cell("tail 3"),
    ];
    // At 5 columns the long cell is five rows; read from its fourth.
    draw(&mut view, &cells, 5, 3);
    view.home();
    draw(&mut view, &cells, 5, 3);
    view.scroll_down(4);
    assert_eq!(draw(&mut view, &cells, 5, 3), ["dddd", "eeee", "last"]);
    // At 10 columns the row with "dddd" is the long cell's second; it
    // stays at the top.
    assert_eq!(
        draw(&mut view, &cells, 10, 3),
        ["cccc dddd", "eeee", "last one"]
    );
}

#[test]
fn a_reset_follows_the_new_transcript() {
    let mut view = TranscriptView::default();
    draw(&mut view, &numbered(10), 10, 3);
    view.scroll_up(3);
    view.reset();
    assert_eq!(
        draw(&mut view, &[cell("new chat")], 10, 3),
        ["", "", "new chat"]
    );
    assert!(view.is_following());
}

#[test]
fn controls_in_the_text_are_drawn_visible() {
    let mut view = TranscriptView::default();
    assert_eq!(draw(&mut view, &[cell("a\x1b[2Jb")], 10, 1), ["a␛[2Jb"]);
}

fn live(rows: &[&str]) -> Vec<Row> {
    rows.iter()
        .map(|r| Row {
            line: Line::from(r.to_string()),
            key: (0, 0),
            copy: CopyRule::default(),
        })
        .collect()
}

#[test]
fn the_live_tail_is_drawn_under_the_cells_and_scrolls_with_them() {
    let mut view = TranscriptView::default();
    let cells = numbered(3);
    view.set_live(live(&["live a", "live b"]));
    assert_eq!(
        draw(&mut view, &cells, 10, 3),
        ["line 3", "live a", "live b"]
    );
    view.scroll_up(2);
    assert_eq!(
        draw(&mut view, &cells, 10, 3),
        ["line 1", "line 2", "line 3"]
    );
    assert_eq!(view.rows_below(), 2);
    // It grows below the view.
    view.set_live(live(&["live a", "live b", "live c"]));
    assert_eq!(draw(&mut view, &cells, 10, 3)[0], "line 1");
    assert_eq!(view.rows_below(), 3);
}

#[test]
fn read_back_into_the_tail_the_text_stays_when_it_becomes_a_cell() {
    let mut view = TranscriptView::default();
    let mut cells = numbered(2);
    view.set_live(live(&["a", "b", "c", "d", "e", "f"]));
    draw(&mut view, &cells, 10, 3);
    view.scroll_up(2);
    assert_eq!(draw(&mut view, &cells, 10, 3), ["b", "c", "d"]);
    // "a" to "d" move up into a cell; the tail goes on with the rest.
    cells.push(cell("a\nb\nc\nd"));
    view.set_live(live(&["e", "f", "g"]));
    assert_eq!(draw(&mut view, &cells, 10, 3), ["b", "c", "d"]);
    assert_eq!(view.rows_below(), 3);
    assert!(!view.is_following());
}

#[test]
fn a_tail_that_shrinks_under_the_view_follows_the_end() {
    let mut view = TranscriptView::default();
    let cells = numbered(1);
    view.set_live(live(&["a", "b", "c", "d", "e"]));
    draw(&mut view, &cells, 10, 2);
    view.scroll_up(1);
    assert_eq!(draw(&mut view, &cells, 10, 2), ["c", "d"]);
    view.set_live(live(&["a"]));
    assert_eq!(draw(&mut view, &cells, 10, 2), ["line 1", "a"]);
    assert!(view.is_following());
}

#[test]
fn read_back_into_the_tail_a_resize_keeps_its_row() {
    let mut view = TranscriptView::default();
    let cells = vec![cell("aaaa bbbb")];
    view.set_live(live(&["a", "b", "c", "d", "e"]));
    draw(&mut view, &cells, 10, 2);
    view.scroll_up(2);
    assert_eq!(draw(&mut view, &cells, 10, 2), ["b", "c"]);
    // The cell is two rows at 5 columns, not one: the tail's row stays.
    assert_eq!(draw(&mut view, &cells, 5, 2), ["b", "c"]);
}

// Selection (kb d150).

const MESSAGE: &str = "explain how the tunnel guard restarts ssh\nthanks";

/// `view` drawn into a `width` x `height` buffer.
fn render(view: &mut TranscriptView, cells: &[Cell], width: u16, height: u16) -> Buffer {
    let area = Rect::new(0, 0, width, height);
    let mut buf = Buffer::empty(area);
    view.render(cells, area, &mut buf);
    buf
}

/// The reversed cells of screen row `y`, as `x` marks.
fn reversed(buf: &Buffer, y: u16) -> String {
    (0..buf.area.width)
        .map(|x| {
            if buf[(x, y)].modifier.contains(Modifier::REVERSED) {
                'x'
            } else {
                '.'
            }
        })
        .collect::<String>()
        .trim_end_matches('.')
        .to_string()
}

#[test]
fn a_drag_selects_the_text_not_the_gutter_and_release_gives_it() {
    let mut view = TranscriptView::default();
    let cells = [Cell::user(MESSAGE)];
    let now = Instant::now();
    assert_eq!(
        draw(&mut view, &cells, 24, 5),
        [
            "",
            "you › explain how the",
            "      tunnel guard",
            "      restarts ssh",
            "      thanks",
        ]
    );
    // From the gutter of the first row to the end of `ssh`.
    assert!(view.press(2, 1, false, now));
    view.drag(10, 2);
    view.drag(17, 3);
    let buf = render(&mut view, &cells, 24, 5);
    assert_eq!(reversed(&buf, 1), "......xxxxxxxxxxxxxxx");
    assert_eq!(reversed(&buf, 2), "......xxxxxxxxxxxx");
    assert_eq!(reversed(&buf, 3), "......xxxxxxxxxxxx");
    assert_eq!(reversed(&buf, 4), "");
    assert_eq!(
        view.release(17, 3).as_deref(),
        Some("explain how the tunnel guard restarts ssh")
    );
    // Released, it stays selected and drawn until something drops it.
    assert!(view.has_selection());
    // Dragged the other way, the same text.
    view.clear_selection();
    assert!(view.press(17, 3, false, now + Duration::from_secs(1)));
    view.drag(6, 1);
    assert_eq!(
        view.release(6, 1).as_deref(),
        Some("explain how the tunnel guard restarts ssh")
    );
}

#[test]
fn a_click_selects_nothing_and_drops_what_was_selected() {
    let mut view = TranscriptView::default();
    let cells = [Cell::user(MESSAGE)];
    let now = Instant::now();
    draw(&mut view, &cells, 24, 5);
    view.press(6, 1, false, now);
    view.drag(12, 1);
    assert_eq!(view.release(12, 1).as_deref(), Some("explain"));
    view.press(8, 2, false, now + Duration::from_secs(1));
    assert_eq!(view.release(8, 2), None);
    assert!(!view.has_selection());
    // Off the rows (the blank space above a short transcript): no
    // selection starts.
    let mut short = TranscriptView::default();
    draw(&mut short, &numbered(1), 10, 3);
    assert!(!short.press(0, 0, false, now));
    assert!(short.press(0, 2, false, now));
}

#[test]
fn a_double_click_takes_a_word_and_a_triple_its_logical_line() {
    let mut view = TranscriptView::default();
    let cells = [Cell::user(MESSAGE)];
    let now = Instant::now();
    draw(&mut view, &cells, 24, 5);
    view.press(8, 2, false, now);
    view.release(8, 2);
    view.press(8, 2, false, now + Duration::from_millis(100));
    assert_eq!(view.release(8, 2).as_deref(), Some("tunnel"));
    view.press(8, 2, false, now + Duration::from_millis(200));
    assert_eq!(
        view.release(8, 2).as_deref(),
        Some("explain how the tunnel guard restarts ssh")
    );
    // Too slow, or elsewhere: a click again.
    view.press(8, 2, false, now + Duration::from_secs(2));
    assert_eq!(view.release(8, 2), None);
}

#[test]
fn shift_click_moves_the_end_of_the_selection() {
    let mut view = TranscriptView::default();
    let cells = [Cell::user(MESSAGE)];
    let now = Instant::now();
    draw(&mut view, &cells, 24, 5);
    view.press(6, 1, false, now);
    view.drag(12, 1);
    view.release(12, 1);
    assert!(view.press(11, 4, true, now + Duration::from_secs(1)));
    assert_eq!(
        view.release(11, 4).as_deref(),
        Some("explain how the tunnel guard restarts ssh\nthanks")
    );
}

#[test]
fn a_selection_holds_the_view_still_while_rows_arrive() {
    let mut view = TranscriptView::default();
    let now = Instant::now();
    assert_eq!(
        draw(&mut view, &numbered(10), 10, 3),
        ["line 8", "line 9", "line 10"]
    );
    view.press(0, 1, false, now);
    view.drag(5, 1);
    assert_eq!(view.release(5, 1).as_deref(), Some("line 9"));
    // New rows below do not move the text under the selection.
    assert_eq!(
        draw(&mut view, &numbered(12), 10, 3),
        ["line 8", "line 9", "line 10"]
    );
    assert_eq!(view.selected_text().as_deref(), Some("line 9"));
    assert_eq!(view.rows_below(), 2);
    // Dropped, the view stays where it was read.
    view.clear_selection();
    assert_eq!(draw(&mut view, &numbered(12), 10, 3)[0], "line 8");
}

#[test]
fn a_resize_or_ctrl_t_drops_the_selection() {
    let mut view = TranscriptView::default();
    let cells = [Cell::user(MESSAGE)];
    let now = Instant::now();
    draw(&mut view, &cells, 24, 5);
    view.press(6, 1, false, now);
    view.drag(12, 1);
    view.release(12, 1);
    draw(&mut view, &cells, 30, 5);
    assert!(!view.has_selection());
    draw(&mut view, &cells, 30, 5);
    view.press(6, 1, false, now + Duration::from_secs(1));
    view.drag(12, 1);
    view.release(12, 1);
    view.set_expanded(true);
    assert!(!view.has_selection());
}

#[test]
fn a_drag_held_at_the_top_scrolls_back_and_takes_the_selection_along() {
    let mut view = TranscriptView::default();
    let cells = numbered(10);
    let now = Instant::now();
    draw(&mut view, &cells, 10, 3);
    view.press(6, 2, false, now);
    // Along the row pressed: no scrolling.
    view.drag(0, 2);
    assert_eq!(view.next_edge_scroll(now), None);
    view.drag(0, 0);
    assert_eq!(view.next_edge_scroll(now), Some(now));
    assert!(view.tick_edge(now));
    assert!(!view.tick_edge(now + Duration::from_millis(10)));
    assert!(view.tick_edge(now + EDGE_SCROLL));
    assert_eq!(
        draw(&mut view, &cells, 10, 3),
        ["line 6", "line 7", "line 8"]
    );
    assert_eq!(
        view.release(0, 0).as_deref(),
        Some("line 6\nline 7\nline 8\nline 9\nline 10")
    );
    assert_eq!(view.next_edge_scroll(now), None);
}

#[test]
fn the_live_tail_can_be_selected() {
    let mut view = TranscriptView::default();
    let cells = numbered(1);
    view.set_live(live(&["live a", "live b"]));
    let now = Instant::now();
    assert_eq!(
        draw(&mut view, &cells, 10, 3),
        ["line 1", "live a", "live b"]
    );
    view.press(0, 0, false, now);
    view.drag(5, 2);
    assert_eq!(
        view.release(5, 2).as_deref(),
        Some("line 1\nlive a\nlive b")
    );
}

#[test]
fn text_changing_under_a_selection_drops_it() {
    let mut view = TranscriptView::default();
    let cells = numbered(1);
    view.set_live(live(&["live a", "live b"]));
    let now = Instant::now();
    draw(&mut view, &cells, 10, 3);
    view.press(0, 2, false, now);
    view.drag(5, 2);
    assert_eq!(view.release(5, 2).as_deref(), Some("live b"));
    // Rows arriving below leave it.
    view.set_live(live(&["live a", "live b", "live c"]));
    draw(&mut view, &cells, 10, 3);
    assert!(view.has_selection());
    // Its row drawn anew with other text: dropped.
    view.set_live(live(&["live a", "live B", "live c"]));
    draw(&mut view, &cells, 10, 3);
    assert!(!view.has_selection());
    // A cell laid out again with other rows, the same.
    let mut view = TranscriptView::default();
    let mut cells = vec![cell("one"), cell("two")];
    draw(&mut view, &cells, 10, 3);
    view.press(0, 2, false, now + Duration::from_secs(1));
    view.drag(2, 2);
    assert_eq!(view.release(2, 2).as_deref(), Some("two"));
    cells[0] = cell("one\nmore");
    view.changed(0);
    draw(&mut view, &cells, 10, 3);
    assert!(!view.has_selection());
}

#[test]
fn a_drag_over_nothing_a_copy_takes_selects_nothing() {
    let mut view = TranscriptView::default();
    let cells = [Cell::user(MESSAGE)];
    let now = Instant::now();
    draw(&mut view, &cells, 24, 5);
    // Within the `you › ` gutter.
    view.press(0, 1, false, now);
    view.drag(4, 1);
    assert!(!view.has_selection());
    assert_eq!(view.release(4, 1), None);
    assert!(!view.has_selection());
}

#[test]
fn shift_click_at_an_edge_does_not_scroll() {
    let mut view = TranscriptView::default();
    let cells = numbered(10);
    let now = Instant::now();
    draw(&mut view, &cells, 10, 3);
    view.press(0, 1, false, now);
    view.drag(5, 1);
    view.release(5, 1);
    assert!(view.press(3, 2, true, now + Duration::from_secs(1)));
    assert_eq!(view.next_edge_scroll(now), None);
    assert!(!view.tick_edge(now + Duration::from_secs(1)));
}

#[test]
fn a_drag_held_at_the_bottom_keeps_the_view_held_and_ends_under_the_pointer() {
    let mut view = TranscriptView::default();
    let mut cells = numbered(10);
    let now = Instant::now();
    draw(&mut view, &cells, 10, 3);
    view.scroll_up(3);
    assert_eq!(
        draw(&mut view, &cells, 10, 3),
        ["line 5", "line 6", "line 7"]
    );
    view.press(0, 0, false, now);
    view.drag(3, 2);
    assert!(view.tick_edge(now));
    assert_eq!(
        draw(&mut view, &cells, 10, 3),
        ["line 6", "line 7", "line 8"]
    );
    // The end follows the pointer's cell, column 3 of the row under it.
    assert_eq!(
        view.selected_text().as_deref(),
        Some("line 5\nline 6\nline 7\nline")
    );
    for n in 1..=3 {
        view.tick_edge(now + EDGE_SCROLL * n);
    }
    assert_eq!(
        draw(&mut view, &cells, 10, 3),
        ["line 8", "line 9", "line 10"]
    );
    // At the end: nothing to scroll, no more frames asked for.
    assert!(!view.tick_edge(now + EDGE_SCROLL * 4));
    assert_eq!(view.next_edge_scroll(now + EDGE_SCROLL * 5), None);
    // Still held: rows arriving do not move the text.
    cells = numbered(12);
    assert_eq!(
        draw(&mut view, &cells, 10, 3),
        ["line 8", "line 9", "line 10"]
    );
    assert!(!view.is_following());
}

#[test]
fn a_short_transcript_keeps_its_place_while_a_selection_is_live() {
    let mut view = TranscriptView::default();
    let now = Instant::now();
    assert_eq!(
        draw(&mut view, &numbered(2), 10, 5),
        ["", "", "", "line 1", "line 2"]
    );
    view.press(0, 3, false, now);
    view.drag(5, 3);
    assert_eq!(view.release(5, 3).as_deref(), Some("line 1"));
    // New rows go below; `line 1` stays on the screen row it was on.
    assert_eq!(
        draw(&mut view, &numbered(4), 10, 5),
        ["", "", "", "line 1", "line 2"]
    );
    assert_eq!(view.rows_below(), 2);
    assert_eq!(view.selected_text().as_deref(), Some("line 1"));
    // Dropped, it goes back to the bottom.
    view.clear_selection();
    assert_eq!(
        draw(&mut view, &numbered(4), 10, 5),
        ["", "line 1", "line 2", "line 3", "line 4"]
    );
}

// The pinned prompt (kb d203), after Codex's `prompt_header_tests.rs`.

fn lines(prefix: &str, n: usize) -> String {
    (1..=n)
        .map(|i| format!("{prefix}{i}"))
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn the_top_row_pins_the_message_above_and_yields_to_a_message_on_screen() {
    let cells = vec![
        Cell::user("First question"),
        cell("one\ntwo\nthree\nfour\nfive"),
        Cell::user("Second café\nquestion"),
        // Whitespace alone is passed over.
        Cell::user("   "),
        cell("six\nseven\neight\nnine\nten"),
    ];
    let mut view = TranscriptView::default();
    // Following the end: the two lines of the message joined.
    assert_eq!(
        draw(&mut view, &cells, 30, 5),
        [
            "you › Second café question",
            "seven",
            "eight",
            "nine",
            "ten"
        ]
    );
    assert_eq!(view.pinned(), Some(2));
    assert_eq!(view.page(), 4);
    // Read back into the first answer.
    view.home();
    view.scroll_down(2);
    assert_eq!(
        draw(&mut view, &cells, 30, 5),
        ["you › First question", "one", "two", "three", "four"]
    );
    // The message's own row at the top, or the blank above it: nothing.
    view.scroll_up(1);
    assert_eq!(
        draw(&mut view, &cells, 30, 5),
        ["you › First question", "one", "two", "three", "four"]
    );
    assert_eq!(view.pinned(), None);
    view.home();
    assert_eq!(
        draw(&mut view, &cells, 30, 5),
        ["", "you › First question", "one", "two", "three"]
    );
    assert_eq!(view.pinned(), None);
    // Too short or too narrow: every row is the transcript's.
    view.end();
    assert_eq!(draw(&mut view, &cells, 30, 3), ["eight", "nine", "ten"]);
    assert_eq!(draw(&mut view, &cells, 15, 4)[0], "seven");
    assert_eq!(view.pinned(), None);
}

#[test]
fn the_pinned_row_is_the_messages_own_first_row() {
    for message in ["keep going", "\x1b[31mred\x07"] {
        let width = 30;
        let mut alone = TranscriptView::default();
        let own = render(&mut alone, &[Cell::user(message)], width, 2);
        let cells = [Cell::user(message), cell(&lines("row ", 8))];
        let mut view = TranscriptView::default();
        let pinned = render(&mut view, &cells, width, 7);
        let w = usize::from(width);
        assert_eq!(pinned.content[..w], own.content[w..2 * w], "{message:?}");
    }
}

#[test]
fn a_message_however_far_up_is_pinned() {
    let check = |cells: &[Cell], view: &mut TranscriptView| {
        assert_eq!(draw(view, cells, 40, 8)[0], "you › the question");
        assert_eq!(view.pinned(), Some(0));
    };
    let long = [Cell::user("the question"), cell(&lines("answer ", 5_000))];
    let mut view = TranscriptView::default();
    check(&long, &mut view);
    view.home();
    view.scroll_down(2_500);
    check(&long, &mut view);
    // One row below its `you › ` row.
    view.home();
    view.scroll_down(2);
    check(&long, &mut view);
    // Above 500 tool cards.
    let mut cards = vec![Cell::user("the question")];
    cards.extend((0..500).map(|i| {
        Cell::Tool(crate::cells::ToolCard::new(
            &format!("c{i}"),
            "run_shell",
            "ls",
        ))
    }));
    let mut view = TranscriptView::default();
    check(&cards, &mut view);
    view.scroll_up(250);
    check(&cards, &mut view);
    // Above a compaction marker and the turns after it.
    let mut compacted = vec![Cell::user("the question"), cell("ok")];
    compacted.push(cell("12 turns summarized, 84k → 9k tokens"));
    compacted.extend((0..100).map(|i| cell(&format!("notice {i}"))));
    check(&compacted, &mut TranscriptView::default());
}

#[test]
fn a_message_taller_than_the_screen_read_in_its_middle_pins_itself() {
    let cells = [Cell::user(&lines("line ", 30)), cell("ok")];
    let mut view = TranscriptView::default();
    draw(&mut view, &cells, 40, 6);
    view.home();
    view.scroll_down(5);
    assert_eq!(
        draw(&mut view, &cells, 40, 6),
        [
            "you › line 1 line 2 line 3 line 4 line…",
            "      line 5",
            "      line 6",
            "      line 7",
            "      line 8",
            "      line 9",
        ]
    );
    assert_eq!(view.pinned(), Some(0));
}

#[test]
fn the_turns_message_stays_pinned_over_the_live_tail() {
    let cells = [cell("earlier"), Cell::user("q")];
    let mut view = TranscriptView::default();
    let rows: Vec<String> = (1..=50).map(|i| format!("live {i}")).collect();
    let rows: Vec<&str> = rows.iter().map(String::as_str).collect();
    view.set_live(live(&rows));
    assert_eq!(
        draw(&mut view, &cells, 20, 4),
        ["you › q", "live 48", "live 49", "live 50"]
    );
    // Read back inside the tail.
    view.scroll_up(20);
    assert_eq!(
        draw(&mut view, &cells, 20, 4),
        ["you › q", "live 28", "live 29", "live 30"]
    );
}

#[test]
fn rows_below_and_the_page_count_the_rows_under_the_pinned_row() {
    let cells = [Cell::user("q"), cell(&lines("", 20))];
    let mut view = TranscriptView::default();
    assert_eq!(
        draw(&mut view, &cells, 20, 6),
        ["you › q", "16", "17", "18", "19", "20"]
    );
    assert_eq!((view.page(), view.rows_below()), (5, 0));
    // One row back from the end is one row.
    view.scroll_up(1);
    assert_eq!(
        draw(&mut view, &cells, 20, 6),
        ["you › q", "15", "16", "17", "18", "19"]
    );
    assert_eq!(view.rows_below(), 1);
    view.end();
    draw(&mut view, &cells, 20, 6);
    view.scroll_up(3);
    assert_eq!(
        draw(&mut view, &cells, 20, 6),
        ["you › q", "13", "14", "15", "16", "17"]
    );
    assert_eq!(view.rows_below(), 3);
    view.scroll_down(2);
    assert_eq!(draw(&mut view, &cells, 20, 6)[5], "19");
    assert!(!view.is_following());
    view.scroll_down(1);
    draw(&mut view, &cells, 20, 6);
    assert!(view.is_following());
}

#[test]
fn nothing_is_pinned_above_the_first_message_or_in_a_short_transcript() {
    let mut view = TranscriptView::default();
    let cells = [Cell::user("q"), cell("a")];
    assert_eq!(
        draw(&mut view, &cells, 20, 6),
        ["", "", "", "", "you › q", "a"]
    );
    assert_eq!(view.pinned(), None);
    let header = Cell::Header(crate::header::Header {
        colors: crate::header::Colors::Indexed,
        version: "0.1.0".into(),
        directory: "~/p".into(),
        ghost: true,
        art: false,
        dissolve: 0,
    });
    // Under the centipede header, drawn from the top: nothing until the
    // message scrolls off.
    let cells = [header, Cell::user("q"), cell(&lines("a", 20))];
    view.reset();
    draw(&mut view, &cells, 40, 6);
    assert_eq!(view.pinned(), Some(1));
    view.home();
    draw(&mut view, &cells, 40, 6);
    assert_eq!(view.pinned(), None);
    // Notices before the first message pin nothing.
    let cells = [cell(&lines("notice ", 20)), Cell::user("q")];
    view.reset();
    assert_eq!(draw(&mut view, &cells, 40, 6)[0], "notice 17");
    assert_eq!(view.pinned(), None);
}

#[test]
fn the_pinned_message_follows_changes_to_the_cells() {
    let mut cells = vec![
        Cell::user("one"),
        cell(&lines("a", 20)),
        Cell::user("two"),
        cell(&lines("b", 20)),
    ];
    let mut view = TranscriptView::default();
    assert_eq!(draw(&mut view, &cells, 30, 6)[0], "you › two");
    // `/rewind`'s pick: the chosen message brought into view, the one
    // before it pinned over the rows above.
    cells[2] = Cell::user_chosen("two");
    view.changed(2);
    view.reveal(2);
    let rows = draw(&mut view, &cells, 30, 6);
    assert_eq!(rows[0], "you › one");
    assert!(rows.contains(&"you › two".to_string()), "{rows:?}");
    // Read back to where the chosen message's last row would be the
    // page's last but for the pinned row: it is brought into view too.
    cells[2] = Cell::user("two");
    view.changed(2);
    draw(&mut view, &cells, 30, 6);
    view.home();
    view.scroll_down(18);
    assert_eq!(draw(&mut view, &cells, 30, 6)[0], "you › one");
    cells[2] = Cell::user_chosen("two");
    view.changed(2);
    view.reveal(2);
    let rows = draw(&mut view, &cells, 30, 6);
    assert!(rows.contains(&"you › two".to_string()), "{rows:?}");
    // A cell that stops being a message.
    view.end();
    cells[2] = cell("notice");
    view.changed(2);
    assert_eq!(draw(&mut view, &cells, 30, 6)[0], "you › one");
    // Ctrl-T and a resize lay everything out again.
    view.set_expanded(true);
    assert_eq!(draw(&mut view, &cells, 30, 6)[0], "you › one");
    assert_eq!(draw(&mut view, &cells, 25, 7)[0], "you › one");
    // A new transcript.
    let cells = [Cell::user("three"), cell(&lines("c", 20))];
    view.reset();
    assert_eq!(draw(&mut view, &cells, 30, 6)[0], "you › three");
}

/// Two turns whose second answer is `extra + 1` rows, the last `done
/// 10:16 AM`: following the end at height `4 + extra`, reserving the
/// pinned row would bring the second message's blank row to the top.
fn boundary(extra: usize) -> Vec<Cell> {
    let mut last = lines("x", extra);
    if extra > 0 {
        last.push('\n');
    }
    last.push_str("done 10:16 AM");
    vec![
        Cell::user("First question"),
        cell(&lines("a", 6)),
        Cell::user("Second question"),
        cell(&last),
    ]
}

#[test]
fn at_a_turn_boundary_a_press_never_moves_the_text() {
    for extra in 0..3 {
        let cells = boundary(extra);
        let height = 4 + u16::try_from(extra).unwrap();
        for width in [40, 15] {
            for dragged in [false, true] {
                let what = format!("{width}x{height}, dragged {dragged}");
                let now = Instant::now();
                let mut view = TranscriptView::default();
                let before = render(&mut view, &cells, width, height);
                assert_eq!(view.pinned(), None, "{what}");
                assert!(view.press(5, height - 1, false, now), "{what}");
                assert_eq!(render(&mut view, &cells, width, height), before, "{what}");
                if !dragged {
                    assert_eq!(view.release(5, height - 1), None, "{what}");
                    assert_eq!(render(&mut view, &cells, width, height), before, "{what}");
                    assert!(view.is_following(), "{what}");
                    continue;
                }
                view.drag(13, height - 1);
                assert_eq!(
                    view.release(13, height - 1).as_deref(),
                    Some("10:16 AM"),
                    "{what}"
                );
                let selected = render(&mut view, &cells, width, height);
                assert_eq!(
                    draw(&mut view, &cells, width, height),
                    {
                        let mut v = TranscriptView::default();
                        draw(&mut v, &cells, width, height)
                    },
                    "{what}"
                );
                assert_eq!(reversed(&selected, height - 1), ".....xxxxxxxx", "{what}");
            }
        }
    }
}

#[test]
fn held_where_it_gave_way_until_a_scroll_or_the_width_changes() {
    let cells = boundary(1);
    for how in ["scroll", "width", "height"] {
        let now = Instant::now();
        let mut view = TranscriptView::default();
        let before = draw(&mut view, &cells, 40, 5);
        view.press(5, 4, false, now);
        view.drag(13, 4);
        assert_eq!(view.release(13, 4).as_deref(), Some("10:16 AM"));
        assert_eq!(draw(&mut view, &cells, 40, 5), before);
        assert_eq!(view.pinned(), None);
        assert!(!view.is_following());
        match how {
            "scroll" => {
                view.scroll_up(1);
                draw(&mut view, &cells, 40, 5);
                assert_eq!(view.pinned(), Some(0), "{how}");
            }
            "width" => {
                draw(&mut view, &cells, 39, 5);
                assert_eq!(view.pinned(), Some(0), "{how}");
            }
            _ => {
                // The live region taking a row (a question box) moves
                // nothing under the selection.
                let rows = draw(&mut view, &cells, 40, 4);
                assert_eq!(view.pinned(), None, "{how}");
                assert_eq!(rows[..], before[..4], "{how}");
                assert_eq!(view.selected_text().as_deref(), Some("10:16 AM"));
            }
        }
    }
}

// A click on the pinned row (WP 9.68, Codex's #52778).

#[test]
fn the_pinned_rows_message_comes_to_the_top() {
    let cells = vec![
        Cell::user("First question"),
        cell(&lines("a", 20)),
        Cell::user("Second question"),
        cell(&lines("b", 20)),
    ];
    let mut view = TranscriptView::default();
    assert_eq!(draw(&mut view, &cells, 30, 6)[0], "you › Second question");
    assert_eq!(view.pinned_at(10, 0), Some(2));
    assert_eq!(view.pinned_at(29, 0), Some(2));
    assert_eq!(view.pinned_at(10, 1), None);
    // Read back into the first answer, a word selected there.
    view.scroll_up(30);
    assert_eq!(draw(&mut view, &cells, 30, 6)[0], "you › First question");
    let now = Instant::now();
    assert!(view.press(0, 2, false, now));
    view.drag(1, 2);
    assert!(view.release(1, 2).is_some());
    view.jump_to(view.pinned_at(3, 0).unwrap());
    assert!(!view.has_selection());
    assert_eq!(
        draw(&mut view, &cells, 30, 6),
        ["you › First question", "a1", "a2", "a3", "a4", "a5"]
    );
    assert_eq!(view.pinned(), None);
    assert_eq!(view.pinned_at(3, 0), None);
    // Rows 1 to 6 of 0 to 43 shown: 37 below.
    assert_eq!(view.rows_below(), 37);
    assert!(!view.is_following());
    // The last message near the end: back to following, its rows shown.
    view.end();
    draw(&mut view, &cells, 30, 6);
    view.jump_to(2);
    let rows = draw(&mut view, &cells, 30, 6);
    assert_eq!(rows[0], "you › Second question");
}

#[test]
fn a_drag_onto_the_pinned_row_is_no_click_on_it() {
    let cells = vec![Cell::user("question"), cell(&lines("a", 20))];
    let mut view = TranscriptView::default();
    let now = Instant::now();
    assert_eq!(
        draw(&mut view, &cells, 30, 6),
        ["you › question", "a16", "a17", "a18", "a19", "a20"]
    );
    // A press on it is no selection: it is the App's to take.
    assert!(!view.press(3, 0, false, now));
    assert!(!view.press(3, 0, true, now));
    // A drag from the rows onto it scrolls back as at the top edge.
    assert!(view.press(1, 3, false, now + Duration::from_secs(1)));
    view.drag(1, 0);
    assert!(view.tick_edge(now + Duration::from_secs(2)));
    assert_eq!(
        draw(&mut view, &cells, 30, 6),
        ["you › question", "a15", "a16", "a17", "a18", "a19"]
    );
    // From the top row's start down to the cell pressed.
    assert_eq!(view.release(1, 0).as_deref(), Some("a15\na16\na17\na1"));
}
