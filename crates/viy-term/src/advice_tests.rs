//! The second look's box: what it shows, and what gives way when there is
//! little room.

use pretty_assertions::assert_eq;

use super::*;

fn advice() -> Advice {
    let option = |title: &str, why: &str, text: &str| Suggestion {
        title: title.into(),
        why: why.into(),
        text: text.into(),
    };
    Advice::new(
        "add redis".into(),
        "It would work, but report.py:14 reads users.csv for every row.".into(),
        vec![
            option(
                "Load the users once",
                "2.8 s to 0.004 s, nothing to install.",
                "move load_users() out of the loop in totals()\nand time it again",
            ),
            option("Add redis", "The first run stays slow.", "add redis"),
        ],
    )
}

fn shown(advice: &Advice, width: usize, rows: usize) -> Vec<String> {
    let rows: Vec<String> = advice
        .rows(width, rows)
        .iter()
        .map(ToString::to_string)
        .collect();
    rows
}

/// The chosen option shows its reason and its text, the others their title.
#[test]
fn the_box_shows_the_verdict_and_the_chosen_option_whole() {
    let mut advice = advice();
    assert_eq!(
        shown(&advice, 52, 20),
        [
            "┌ second look ─────────────────────────────────────┐",
            "│ It would work, but report.py:14 reads users.csv  │",
            "│ for every row.                                   │",
            "│ › 1. Load the users once                         │",
            "│        2.8 s to 0.004 s, nothing to install.     │",
            "│      › move load_users() out of the loop in      │",
            "│        totals()                                  │",
            "│        and time it again                         │",
            "│   2. Add redis                                   │",
            "│ [↑↓] choose   [Enter] use it   [Esc] close       │",
            "└──────────────────────────────────────────────────┘",
        ]
    );
    advice.choose(false);
    advice.choose(false);
    let rows = shown(&advice, 52, 20);
    assert!(rows[4].contains("› 2. Add redis"), "{rows:?}");
    assert!(rows[6].contains("› add redis"), "{rows:?}");
}

/// Every option's title and the keys stay, however little room there is,
/// and the box never takes more than it was given.
#[test]
fn the_text_gives_way_before_the_titles() {
    let advice = advice();
    let rows = shown(&advice, 52, 8);
    assert_eq!(rows.len(), 8);
    assert!(rows[4].contains("2.8 s"), "{rows:?}");
    assert!(rows[5].contains("2. Add redis"), "{rows:?}");
    for room in 0..12 {
        for width in [4, 20, 24, 30, 80] {
            let rows = advice.rows(width, room);
            assert!(rows.len() <= room, "{width} {room}");
        }
    }
}
