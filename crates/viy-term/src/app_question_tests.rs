//! Question boxes in the chat's screen (WP 3.11, ui-plan 6, flag F37):
//! typed-ahead keys never answer, Enter alone takes the default, Ctrl-C at
//! a box answers no, questions wait their turn.

use pretty_assertions::assert_eq;
use viy_protocol::NoticeEvent;
use viy_protocol::NoticeLevel;

use super::*;
use crate::question::GUARD;

fn ask(f: &mut Fixture, id: &str, question: Question) {
    f.app.event(EventMsg::QuestionRequest(QuestionRequestEvent {
        question_id: id.into(),
        question,
    }));
}

fn network() -> Question {
    Question {
        reason: vec![NoticeEvent {
            level: NoticeLevel::Warn,
            code: "approve_auto".into(),
            message: "  wants the network: pip install httpx".into(),
        }],
        ..Question::yes_no_always(Some(QuestionKind::Network), "  run it with network access?")
    }
}

fn answers(ops: &[Op]) -> Vec<(String, Answer)> {
    ops.iter()
        .filter_map(|op| match op {
            Op::QuestionAnswer { id, answer } => Some((id.clone(), *answer)),
            _ => None,
        })
        .collect()
}

impl Fixture {
    /// `code` pressed `gap` after the last key.
    fn key_after(&mut self, gap: Duration, code: KeyCode) {
        self.clock += gap;
        self.app.dirty = true;
        self.app
            .key(KeyEvent::new(code, KeyModifiers::NONE), self.clock);
    }

    /// Lets the clock run past the guard.
    fn wait(&mut self) {
        self.clock += GUARD + Duration::from_millis(1);
    }
}

#[test]
fn a_box_is_drawn_above_the_input_and_answered_once_seen() {
    let mut f = fixture(50, 12);
    f.app.event(started("install httpx"));
    ask(&mut f, "q1", network());
    let screen = f.screen();
    assert_eq!(
        screen[3..],
        [
            "⠋ waiting · 0 s · Esc stops",
            "┌ network access ────────────────────────────────┐",
            "│   wants the network: pip install httpx         │",
            "│   run it with network access? [y/N/a=always]   │",
            "│ [y] yes   [n] no (default)   [a] always        │",
            "│ [⇧Tab] mode                                    │",
            "└────────────────────────────────────────────────┘",
            EMPTY,
            "",
        ],
        "{screen:?}"
    );
    f.wait();
    f.key(KeyCode::Char('a'));
    assert_eq!(
        f.ops(),
        [Op::QuestionAnswer {
            id: "q1".into(),
            answer: Answer::Always
        }]
    );
    // The box gone, the rules are back under the activity line.
    let screen = f.screen();
    assert_eq!(
        screen[4..8],
        [
            "you › install httpx",
            "  wants the network: pip install httpx",
            "  run it with network access? [y/N/a=always] a",
            "⠋ waiting · 0 s · Esc stops",
        ],
        "{screen:?}"
    );
}

/// Scripted type-ahead: keys at a typist's pace, from before the box came
/// up to after it, never answer it; they go to the input box. Only a key
/// after a pause of the guard does.
#[test]
fn typed_ahead_keys_never_answer() {
    let mut seed: u64 = 0x5eed_0b0c;
    let mut next = move |n: u64| {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (seed >> 33) % n
    };
    let keys = ['y', 'Y', 'n', 'a', 'A', 'e', 's', ' ', '\r'];
    for round in 0..300 {
        let mut f = fixture(60, 12);
        f.app.event(started("work"));
        for _ in 0..next(6) {
            let c = keys[next(keys.len() as u64) as usize];
            let code = if c == '\r' {
                KeyCode::Enter
            } else {
                KeyCode::Char(c)
            };
            f.key_after(Duration::from_millis(10 + next(280)), code);
        }
        let question = match next(3) {
            0 => network(),
            1 => Question::yes_no(Some(QuestionKind::Destructive), "  run it?"),
            _ => Question {
                default: Answer::Yes,
                unattended: Answer::Yes,
                ..Question::yes_no(None, "Try the backup region?")
            },
        };
        ask(&mut f, "q1", question);
        // Drawn at some point within the typing.
        f.clock += Duration::from_millis(next(250));
        f.screen();
        for _ in 0..1 + next(12) {
            let c = keys[next(keys.len() as u64) as usize];
            let code = if c == '\r' {
                KeyCode::Enter
            } else {
                KeyCode::Char(c)
            };
            f.key_after(Duration::from_millis(1 + next(299)), code);
            if next(4) == 0 {
                f.screen();
            }
        }
        assert_eq!(answers(&f.ops()), [], "round {round}");
        assert!(f.app.questions.front().is_some(), "round {round}");
        f.wait();
        f.key(KeyCode::Char('n'));
        assert_eq!(
            answers(&f.ops()),
            [("q1".to_string(), Answer::No)],
            "round {round}"
        );
    }
}

#[test]
fn a_key_before_the_guard_goes_to_the_input_box() {
    let mut f = fixture(50, 10);
    ask(&mut f, "q1", Question::yes_no(None, "go?"));
    f.screen();
    f.key(KeyCode::Char('y'));
    assert_eq!(f.ops(), []);
    assert_eq!(f.screen()[7], "› y▮");
    // Still typing: each key starts the guard again.
    f.key_after(Duration::from_millis(290), KeyCode::Char('e'));
    f.key_after(Duration::from_millis(290), KeyCode::Char('s'));
    f.key_after(Duration::from_millis(290), KeyCode::Char('y'));
    assert_eq!(f.ops(), []);
    f.wait();
    f.key(KeyCode::Char('y'));
    assert_eq!(answers(&f.ops()), [("q1".to_string(), Answer::Yes)]);
    assert_eq!(f.screen().last().map(String::as_str), Some(""));
    assert!(f.screen().iter().any(|r| r == "› yesy▮"));
}

#[test]
fn a_paste_starts_the_guard_again() {
    let mut f = fixture(50, 10);
    ask(&mut f, "q1", Question::yes_no(None, "go?"));
    f.screen();
    f.wait();
    f.app.questions.typed(f.clock);
    f.key(KeyCode::Char('y'));
    assert_eq!(answers(&f.ops()), []);
}

#[test]
fn enter_alone_takes_the_default() {
    let mut f = fixture(50, 10);
    ask(
        &mut f,
        "q1",
        Question::yes_no(Some(QuestionKind::Destructive), "  run it?"),
    );
    let resume = Question {
        default: Answer::Yes,
        unattended: Answer::No,
        ..Question::yes_no(None, "Continue a copy of it instead?")
    };
    ask(&mut f, "q2", resume);
    f.screen();
    f.wait();
    f.key(KeyCode::Enter);
    f.screen();
    f.wait();
    f.key(KeyCode::Enter);
    assert_eq!(
        answers(&f.ops()),
        [
            ("q1".to_string(), Answer::No),
            ("q2".to_string(), Answer::Yes)
        ]
    );
    let screen = f.screen();
    assert!(
        screen.iter().any(|r| r == "  run it? [y/N] n"),
        "{screen:?}"
    );
    assert!(
        screen
            .iter()
            .any(|r| r == "Continue a copy of it instead? [Y/n] y"),
        "{screen:?}"
    );
    assert_eq!(f.app.composer.is_empty(), true);
}

#[test]
fn ctrl_c_at_a_box_answers_no_and_the_turn_goes_on() {
    let mut f = fixture(50, 10);
    f.app.event(started("work"));
    ask(
        &mut f,
        "q1",
        Question::yes_no(Some(QuestionKind::Destructive), "  run it?"),
    );
    f.screen();
    f.wait();
    f.ctrl('c');
    assert_eq!(
        f.ops(),
        [Op::QuestionAnswer {
            id: "q1".into(),
            answer: Answer::No
        }]
    );
    f.ctrl('c');
    assert_eq!(f.ops(), [Op::Interrupt]);
}

#[test]
fn ctrl_c_at_a_box_not_yet_taking_keys_stops_the_work_that_asked() {
    // A command's question (`/resume`'s copy): no turn runs.
    let mut f = fixture(50, 10);
    f.type_text("draft");
    ask(
        &mut f,
        "q1",
        Question::yes_no(None, "Continue a copy of it instead?"),
    );
    f.screen();
    f.ctrl('c');
    assert_eq!(f.ops(), [Op::Interrupt]);
    assert!(f.screen().iter().any(|r| r == "› draft▮"));
}

#[test]
fn enter_with_a_draft_sends_it_and_leaves_the_question() {
    let mut f = fixture(50, 12);
    f.app.event(started("work"));
    f.type_text("next");
    let failover = Question {
        default: Answer::Yes,
        unattended: Answer::Yes,
        ..Question::yes_no(None, "Try the backup region?")
    };
    ask(&mut f, "q1", failover);
    f.screen();
    f.wait();
    f.key(KeyCode::Enter);
    assert_eq!(
        f.ops(),
        [Op::UserTurn {
            text: "next".into(),
            images: Vec::new(),
        }]
    );
    assert!(f.app.questions.front().is_some());
}

#[test]
fn a_second_ctrl_c_while_closing_leaves_even_with_a_box() {
    let mut f = fixture(50, 10);
    ask(&mut f, "q1", Question::yes_no(None, "go?"));
    f.screen();
    f.app.close();
    f.ops();
    f.wait();
    assert_eq!(f.ctrl('c'), Some(Flow::Exit));
}

#[test]
fn ctrl_c_before_the_box_is_drawn_stops_the_turn() {
    let mut f = fixture(50, 10);
    f.app.event(started("work"));
    ask(
        &mut f,
        "q1",
        Question::yes_no(Some(QuestionKind::Destructive), "  run it?"),
    );
    f.ctrl('c');
    assert_eq!(f.ops(), [Op::Interrupt]);
    // The engine drops the question with the turn; its line stays.
    f.app
        .event(EventMsg::QuestionResolved(QuestionResolvedEvent {
            question_id: "q1".into(),
            by: None,
        }));
    f.app.event(EventMsg::TurnAborted(TurnAbortedEvent {
        turn_id: "1".into(),
        reason: TurnAbortReason::Interrupted,
    }));
    let screen = f.screen();
    assert_eq!(
        screen[4..6],
        ["  run it? [y/N]", "■ interrupted"],
        "{screen:?}"
    );
    assert!(f.app.questions.front().is_none());
}

#[test]
fn questions_wait_their_turn_and_the_footer_counts_them() {
    let mut f = fixture(50, 12);
    f.app.event(started("work"));
    ask(
        &mut f,
        "q1",
        Question::yes_no(Some(QuestionKind::Fetch), "  let the model read a.example?"),
    );
    ask(
        &mut f,
        "q2",
        Question::yes_no(Some(QuestionKind::Network), "  run it?"),
    );
    let screen = f.screen();
    assert!(
        screen.iter().any(|r| r.starts_with("┌ fetch_url ")),
        "{screen:?}"
    );
    assert_eq!(screen[11], "1 question waiting");
    f.wait();
    f.key(KeyCode::Char('y'));
    let screen = f.screen();
    assert!(
        screen.iter().any(|r| r.starts_with("┌ network access ")),
        "{screen:?}"
    );
    assert_eq!(screen[11], "");
    // The second box was only just drawn: an immediate key cannot answer.
    f.key(KeyCode::Char('y'));
    assert_eq!(answers(&f.ops()), [("q1".to_string(), Answer::Yes)]);
}

#[test]
fn shift_tab_at_a_box_names_it_and_typed_ahead_it_does_not() {
    let mut f = fixture(50, 10);
    ask(
        &mut f,
        "q1",
        Question::yes_no(Some(QuestionKind::Network), "  run it?"),
    );
    f.screen();
    f.key(KeyCode::BackTab);
    assert_eq!(f.ops(), [Op::CycleMode { question: None }]);
    f.wait();
    f.key(KeyCode::BackTab);
    assert_eq!(
        f.ops(),
        [Op::CycleMode {
            question: Some("q1".into())
        }]
    );
    assert!(f.app.questions.front().is_some());
}

#[test]
fn a_box_the_screen_cannot_hold_takes_no_key_and_says_why() {
    let mut f = fixture(50, 6);
    ask(&mut f, "q1", network());
    let screen = f.screen();
    assert!(
        screen.iter().any(|r| r.starts_with("too little room")),
        "{screen:?}"
    );
    f.wait();
    f.key(KeyCode::Char('y'));
    assert_eq!(answers(&f.ops()), []);
    // Taller: the box is drawn whole, then answered after the guard.
    f.input(Input::Resize(50, 12));
    f.screen();
    f.key(KeyCode::Backspace);
    f.wait();
    f.key(KeyCode::Char('y'));
    assert_eq!(answers(&f.ops()), [("q1".to_string(), Answer::Yes)]);
    // Shrunk while it waits: it stops taking keys.
    ask(&mut f, "q2", network());
    f.screen();
    f.wait();
    f.input(Input::Resize(50, 6));
    f.screen();
    f.key(KeyCode::Char('y'));
    assert_eq!(answers(&f.ops()), []);
}

#[test]
fn the_keys_light_up_when_the_guard_ends() {
    let mut f = fixture(50, 10);
    ask(&mut f, "q1", Question::yes_no(None, "go?"));
    f.screen();
    f.app.dirty = false;
    assert_eq!(f.app.next_frame(f.clock), f.app.questions.armed_at());
}

// ---- secrets (the tok PIN, WP 8.1) ------------------------------------------------

fn ask_secret(f: &mut Fixture, id: &str) {
    f.app
        .event(EventMsg::SecretRequest(viy_protocol::SecretRequestEvent {
            question_id: id.into(),
            prompt: "  tok PIN to open the model's git repository (Enter skips):".into(),
            ..Default::default()
        }));
}

fn secrets(ops: &[Op]) -> Vec<(String, Option<String>)> {
    ops.iter()
        .filter_map(|op| match op {
            Op::SecretAnswer { id, secret } => {
                Some((id.clone(), secret.as_ref().map(|s| s.expose().to_string())))
            }
            _ => None,
        })
        .collect()
}

#[test]
fn a_secret_is_typed_unseen_and_sent_on_enter() {
    let mut f = fixture(60, 12);
    f.app.event(started("work"));
    ask_secret(&mut f, "q1");
    let screen = f.screen().join("\n");
    assert!(screen.contains("hidden input"), "{screen}");
    assert!(screen.contains("tok PIN to open"), "{screen}");
    f.wait();
    for c in "4321".chars() {
        f.key(KeyCode::Char(c));
    }
    f.key(KeyCode::Backspace);
    f.key(KeyCode::Char('9'));
    let screen = f.screen();
    let joined = screen.join("\n");
    assert!(!joined.contains("432"), "{joined}");
    assert!(!joined.contains('9'), "{joined}");
    assert!(screen.iter().any(|r| r.starts_with("› ▮")), "{screen:?}"); // the input box is empty
    f.key(KeyCode::Enter);
    assert_eq!(secrets(&f.ops()), [("q1".into(), Some("4329".into()))]);
    let screen = f.screen().join("\n");
    assert!(screen.contains("(given)"), "{screen}");
    assert!(!screen.contains("4329"), "{screen}");
}

#[test]
fn keys_before_the_guard_are_dropped_not_typed_into_the_draft() {
    let mut f = fixture(60, 12);
    f.app.event(started("work"));
    ask_secret(&mut f, "q1");
    f.screen();
    // straight away, before the guard: none of it lands anywhere
    f.key(KeyCode::Char('1'));
    f.key(KeyCode::Char('2'));
    f.key(KeyCode::Enter);
    assert_eq!(f.ops(), []);
    let screen = f.screen();
    assert!(screen.iter().any(|r| r.starts_with("› ▮")), "{screen:?}");
    f.wait();
    f.key(KeyCode::Char('7'));
    f.key(KeyCode::Enter);
    assert_eq!(secrets(&f.ops()), [("q1".into(), Some("7".into()))]);
}

/// A box in front takes the Esc, as Codex's modals do, and a y/N/a box keeps
/// its keys: Esc neither answers it nor stops the turn (Esc stops a turn only
/// with nothing in front, kb d156).
#[test]
fn esc_at_a_box_neither_answers_it_nor_stops_the_turn() {
    let mut f = fixture(50, 12);
    f.app.event(started("install httpx"));
    ask(&mut f, "q1", network());
    f.screen();
    f.wait();
    f.key(KeyCode::Esc);
    assert_eq!(f.ops(), []);
    let screen = f.screen().join("\n");
    assert!(screen.contains("run it with network access?"), "{screen}");
}

#[test]
fn esc_ctrl_c_and_an_empty_enter_give_none() {
    for how in ["esc", "ctrl-c", "enter"] {
        let mut f = fixture(60, 12);
        f.app.event(started("work"));
        ask_secret(&mut f, "q1");
        f.screen();
        f.wait();
        match how {
            "esc" => {
                f.key(KeyCode::Char('5'));
                f.key(KeyCode::Esc);
            }
            "ctrl-c" => {
                f.key(KeyCode::Char('5'));
                f.ctrl('c');
            }
            _ => {
                f.key(KeyCode::Enter);
            }
        }
        let ops = f.ops();
        assert_eq!(secrets(&ops), [("q1".into(), None)], "{how}");
        // Ctrl-C at the secret does not stop the turn
        assert!(!ops.contains(&Op::Interrupt), "{how}");
        let screen = f.screen().join("\n");
        assert!(screen.contains("(none given)"), "{how}: {screen}");
    }
}

#[test]
fn a_secret_the_engine_stopped_waiting_for_goes_unanswered() {
    let mut f = fixture(60, 12);
    f.app.event(started("work"));
    ask_secret(&mut f, "q1");
    f.screen();
    f.app
        .event(EventMsg::QuestionResolved(QuestionResolvedEvent {
            question_id: "q1".into(),
            by: None,
        }));
    let screen = f.screen().join("\n");
    assert!(!screen.contains("hidden input"), "{screen}");
    assert!(screen.contains("(none given)"), "{screen}");
    f.wait();
    f.key(KeyCode::Char('3'));
    assert_eq!(f.ops(), []);
}

/// kb d198: an unsandboxed command's box offers "this chat" as `c`, and
/// `c` answers it; a box without it takes no `c`.
#[test]
fn c_answers_this_chat_where_the_box_offers_it() {
    let mut f = fixture(60, 12);
    f.app.event(started("run the test"));
    let mut q = Question::yes_no(
        Some(QuestionKind::Unsandboxed),
        "  run it outside the sandbox?",
    );
    q.always_waits = true;
    q.this_chat = true;
    ask(&mut f, "q1", q);
    let screen = f.screen();
    assert!(
        screen
            .iter()
            .any(|l| l.contains("run it outside the sandbox? [y/N/c=this chat]")),
        "{screen:?}"
    );
    assert!(
        screen.iter().any(|l| l.contains("[c] this chat")),
        "{screen:?}"
    );
    f.wait();
    f.key(KeyCode::Char('c'));
    assert_eq!(answers(&f.ops()), [("q1".to_string(), Answer::ThisChat)]);
    // the widest yes is never a key typed into a draft
    let mut q = Question::yes_no(
        Some(QuestionKind::Unsandboxed),
        "  run it outside the sandbox?",
    );
    q.this_chat = true;
    ask(&mut f, "q3", q);
    f.screen();
    f.wait();
    f.key(KeyCode::Char('x'));
    f.wait();
    f.key(KeyCode::Char('c'));
    assert_eq!(answers(&f.ops()), []);
    f.wait();
    f.key(KeyCode::Char('n'));
    assert_eq!(answers(&f.ops()), [("q3".to_string(), Answer::No)]);
    ask(&mut f, "q2", network());
    f.screen();
    f.wait();
    f.key(KeyCode::Char('c'));
    assert_eq!(answers(&f.ops()), []);
}

// ---- popups and the bell (kb d199) ------------------------------------------------

/// Turns the chat's popups on; what it sends lands in the list.
fn popups(f: &mut Fixture) -> std::sync::Arc<std::sync::Mutex<Vec<Notification>>> {
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = std::sync::Arc::clone(&seen);
    f.app.notifications(move |n| sink.lock().unwrap().push(n));
    seen
}

/// The bells the terminal has rung.
fn bells(f: &Fixture) -> usize {
    let backend = f.term.backend();
    let events = &backend.vt100().callbacks().events;
    events.iter().filter(|e| *e == "bell").count()
}

fn action(what: &'static str) -> Notification {
    Notification::ActionRequired { what }
}

/// A turn stopping on a box pops up once and rings once, with the next
/// frame; a box queued behind it does neither, and neither does the
/// next frame; once the queue is empty, the next box does both again.
#[test]
fn a_turn_stopping_on_a_box_pops_up_and_rings_once() {
    let mut f = fixture(60, 14);
    let seen = popups(&mut f);
    f.app.event(started("install httpx"));
    f.screen();
    assert_eq!(bells(&f), 0);
    ask(&mut f, "q1", network());
    ask(
        &mut f,
        "q2",
        Question::yes_no(Some(QuestionKind::Destructive), "  run it?"),
    );
    f.screen();
    assert_eq!(*seen.lock().unwrap(), [action("network access")]);
    assert_eq!(bells(&f), 1);
    f.wait();
    f.screen();
    assert_eq!(bells(&f), 1);
    // The second comes to the front: it waited already.
    f.key(KeyCode::Char('n'));
    f.screen();
    f.wait();
    f.key(KeyCode::Char('n'));
    assert_eq!(
        answers(&f.ops()),
        [
            ("q1".to_string(), Answer::No),
            ("q2".to_string(), Answer::No)
        ]
    );
    f.screen();
    assert_eq!(seen.lock().unwrap().len(), 1);
    assert_eq!(bells(&f), 1);
    // Nothing waits now: the same turn stopping again is a new popup.
    ask(
        &mut f,
        "q3",
        Question::yes_no(Some(QuestionKind::Fetch), "  fetch it?"),
    );
    f.screen();
    assert_eq!(
        *seen.lock().unwrap(),
        [action("network access"), action("fetch_url")]
    );
    assert_eq!(bells(&f), 2);
}

/// A box with no turn running (`/up`'s question, a slash command's pick)
/// neither pops up nor rings; a hidden input mid-turn does. "Response
/// ready." for answered and capped turns only, without a bell (kb d186).
#[test]
fn only_a_turn_stopping_or_answering_pops_up() {
    let mut f = fixture(60, 14);
    let seen = popups(&mut f);
    ask(
        &mut f,
        "q1",
        Question::yes_no(None, "Try the backup region?"),
    );
    f.screen();
    assert_eq!(*seen.lock().unwrap(), []);
    f.app
        .event(EventMsg::QuestionResolved(QuestionResolvedEvent {
            question_id: "q1".into(),
            by: None,
        }));
    f.app.event(started("push it"));
    f.app
        .event(EventMsg::SecretRequest(viy_protocol::SecretRequestEvent {
            question_id: "q2".into(),
            prompt: "tok PIN".into(),
            ..Default::default()
        }));
    f.screen();
    f.app
        .event(EventMsg::QuestionResolved(QuestionResolvedEvent {
            question_id: "q2".into(),
            by: None,
        }));
    f.app.event(complete());
    f.app.event(started("again"));
    f.app.event(EventMsg::TurnComplete(TurnCompleteEvent {
        turn_id: "1".into(),
        outcome: TurnOutcome::Capped,
    }));
    f.app.event(started("again"));
    f.app.event(EventMsg::TurnComplete(TurnCompleteEvent {
        turn_id: "1".into(),
        outcome: TurnOutcome::Failed {
            message: "the pod went away".into(),
        },
    }));
    f.app.event(started("again"));
    f.app.event(EventMsg::TurnAborted(TurnAbortedEvent {
        turn_id: "1".into(),
        reason: TurnAbortReason::Interrupted,
    }));
    f.screen();
    assert_eq!(
        *seen.lock().unwrap(),
        [
            action("hidden input"),
            Notification::ResponseReady,
            Notification::ResponseReady
        ]
    );
    assert_eq!(bells(&f), 1);
}

/// A chat that did not turn its popups on rings no bell.
#[test]
fn without_popups_no_bell() {
    let mut f = fixture(60, 14);
    f.app.event(started("install httpx"));
    ask(&mut f, "q1", network());
    f.screen();
    f.app.event(complete());
    f.screen();
    assert_eq!(bells(&f), 0);
}
