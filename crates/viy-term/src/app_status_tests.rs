//! The footer and the tab title (WP 3.10): what they show is what the
//! engine's events said.

use pretty_assertions::assert_eq;
use viy_protocol::BackgroundEvent;
use viy_protocol::BackgroundState;
use viy_protocol::BackgroundTask;
use viy_protocol::EffortChangedEvent;
use viy_protocol::ModeChangedEvent;
use viy_protocol::PodState;
use viy_protocol::PodStatusEvent;
use viy_protocol::TitleChangedEvent;
use viy_protocol::TokenCountEvent;
use viy_testkit::hostile::CORPUS;
use viy_testkit::hostile::foreign_controls;

use viy_protocol::SecretRequestEvent;

use super::*;
use crate::question::GUARD;
use crate::tabtitle;
use crate::tabtitle::Encoding;

fn statuses() -> Vec<EventMsg> {
    vec![
        EventMsg::ModeChanged(ModeChangedEvent {
            mode: "auto".into(),
            label: "⏵⏵ auto".into(),
        }),
        EventMsg::EffortChanged(EffortChangedEvent {
            effort: "medium".into(),
            backend: None,
            profile: None,
            model: None,
        }),
        EventMsg::TokenCount(TokenCountEvent {
            estimated: false,
            used: 107_000,
            budget: 262_000,
            auto_compact_at: Some(222_700),
        }),
        EventMsg::PodStatus(PodStatusEvent {
            backend: "runpod".into(),
            model: None,
            state: PodState::Ready,
            gpu: Some("A100".into()),
            price_usd_per_hour: Some(1.79),
            spent_usd: Some(0.61),
            idle_seconds_left: Some(52 * 60),
            tunnel_up: Some(true),
        }),
        EventMsg::Background(BackgroundEvent {
            task: BackgroundTask::Title,
            state: BackgroundState::Started,
            progress: None,
        }),
        EventMsg::TitleChanged(TitleChangedEvent {
            title: "Pod costs".into(),
        }),
    ]
}

#[test]
fn the_footer_shows_the_engines_statuses() {
    let mut f = fixture(132, 6);
    for msg in statuses() {
        f.app.event(msg);
    }
    insta::assert_snapshot!(f.screen().join("\n"));
    // Narrow, the least important go first; what is left still fits.
    let mut f = fixture(60, 6);
    for msg in statuses() {
        f.app.event(msg);
    }
    f.app.event(started("q"));
    f.type_text("next");
    f.key(KeyCode::Enter);
    let footer = f.screen().pop().unwrap();
    assert_eq!(footer, "⏵⏵ auto │ ctx 41% 107K/262K │ 1 queued");
}

/// A status ends nothing: a turn running goes on.
#[test]
fn statuses_mid_turn_leave_the_turn_alone() {
    let mut f = fixture(80, 8);
    f.app.event(started("q"));
    f.app.event(delta("half an answer"));
    for msg in statuses() {
        f.app.event(msg);
    }
    let screen = f.screen();
    assert!(
        screen.iter().any(|r| r.contains("half an answer")),
        "{screen:#?}"
    );
    // At 80 columns the effort is the first to go.
    assert_eq!(
        screen[7],
        "⏵⏵ auto │ ctx 41% 107K/262K │ A100 1.79$/h · 0.61$ │ idle 52m │ tunnel ok"
    );
}

/// The titles written, in order, read from the bytes. The terminal saw
/// nothing else beyond the cells: OSC 0 sets the icon name and the title
/// (vt100 reports a title holding `;` as an OSC of more parameters, where
/// xterm and VTE take all after `0;` as the title).
fn titles(f: &Fixture) -> Vec<String> {
    let backend = f.term.backend();
    for e in backend.vt100().callbacks().foreign() {
        assert!(
            e.starts_with("title ") || e.starts_with("icon name ") || e.starts_with("osc [\"0\","),
            "{e}"
        );
    }
    let written = String::from_utf8_lossy(backend.written()).into_owned();
    written
        .split("\x1b]0;")
        .skip(1)
        .map(|rest| rest.split('\x07').next().unwrap_or_default().to_string())
        .collect()
}

/// rp's `test_untouched_until_opened`: a chat that did not turn the tab
/// title on never writes one, through a whole turn.
#[test]
fn the_tab_title_is_untouched_unless_turned_on() {
    let mut f = fixture(40, 6);
    f.screen();
    f.app.event(started("hello there"));
    f.screen();
    f.app.event(EventMsg::TitleChanged(TitleChangedEvent {
        title: "x".into(),
    }));
    f.app.event(complete());
    f.screen();
    assert_eq!(titles(&f), Vec::<String>::new());
}

/// rp's `test_spins_while_busy_and_restores_on_close`: idle before, a
/// spinner frame per frame drawn during the turn, idle after, each
/// written once. (Its pause at a box is the title asking for you, below.)
#[test]
fn the_tab_title_spins_during_a_turn() {
    let mut f = fixture(40, 6);
    f.app.tab_title(Encoding::Unicode);
    f.screen();
    f.screen();
    assert_eq!(titles(&f), ["✳ viy chat"]);
    f.app.event(started("hello there"));
    f.app.event(EventMsg::TitleChanged(TitleChangedEvent {
        title: "hello there".into(),
    }));
    for _ in 0..3 {
        f.screen();
        if let Some(turn) = &mut f.app.turn {
            turn.started -= SPINNER_FRAME;
        }
    }
    f.app.event(complete());
    f.screen();
    assert_eq!(
        titles(&f),
        [
            "✳ viy chat",
            "⠋ hello there",
            "⠙ hello there",
            "⠹ hello there",
            "✳ hello there"
        ]
    );
    // Written with the frame: each OSC 0 sits in the frame's bytes.
    let written = String::from_utf8_lossy(f.term.backend().written()).into_owned();
    assert_eq!(written.matches("\x1b]0;").count(), 5);
    // After Ctrl-Z the terminal shows the shell's title: written again.
    f.app.retitle();
    f.screen();
    assert_eq!(titles(&f).last().unwrap(), "✳ hello there");
    assert_eq!(titles(&f).len(), 6);
}

fn ask(f: &mut Fixture, id: &str, question: Question) {
    f.app.event(EventMsg::QuestionRequest(QuestionRequestEvent {
        question_id: id.into(),
        question,
    }));
}

fn network() -> Question {
    Question::yes_no_always(Some(QuestionKind::Network), "  run it with network access?")
}

const ASKS: &str = "❗ Action required · install httpx";
const ASKS_WHITE: &str = "❕ Action required · install httpx";

/// Whether `title` is the spinner before `name`.
fn spins(title: &str, name: &str) -> bool {
    let mut chars = title.chars();
    chars.next().is_some_and(|c| tabtitle::FRAMES.contains(&c))
        && chars.as_str() == format!(" {name}")
}

/// rp's `test_turn_spins_and_approval_prompt_pauses`, as kb d199 has it:
/// a box mid-turn stops the spinner and the title asks for you, its mark
/// changing once a second from the frame that first showed it; once the
/// box is answered the spinner is back.
#[test]
fn the_tab_title_asks_for_you_while_a_box_waits() {
    let mut f = fixture(60, 12);
    f.app.tab_title(Encoding::Unicode);
    f.app.event(started("install httpx"));
    f.app.event(EventMsg::TitleChanged(TitleChangedEvent {
        title: "install httpx".into(),
    }));
    f.screen();
    ask(&mut f, "q1", network());
    f.screen();
    f.clock += Duration::from_millis(999);
    f.screen();
    f.clock += Duration::from_millis(1);
    f.screen();
    f.clock += tabtitle::BLINK;
    f.screen();
    assert_eq!(titles(&f)[1..], [ASKS, ASKS_WHITE, ASKS]);
    assert!(spins(&titles(&f)[0], "install httpx"), "{:?}", titles(&f));
    // Answered (seen long enough ago): the turn goes on, the spinner too.
    f.key(KeyCode::Char('y'));
    assert!(f.app.questions.front().is_none());
    f.screen();
    let shown = titles(&f);
    assert!(spins(shown.last().unwrap(), "install httpx"), "{shown:?}");
    assert_eq!(shown.len(), 5);
    // A new box starts the blink again from the red mark.
    ask(&mut f, "q2", network());
    f.clock += Duration::from_millis(400);
    f.screen();
    assert_eq!(titles(&f).last().unwrap(), ASKS);
}

/// Whatever asked: a box with no turn running (`/up`'s question), a hidden
/// input, a box answered by the mode or one nobody waits for any more;
/// the title asks while any box waits and is idle once none does.
#[test]
fn the_tab_title_asks_for_every_box_until_none_waits() {
    let mut f = fixture(60, 12);
    f.app.tab_title(Encoding::Unicode);
    f.app.event(EventMsg::TitleChanged(TitleChangedEvent {
        title: "install httpx".into(),
    }));
    f.screen();
    let failover = Question {
        default: Answer::Yes,
        unattended: Answer::Yes,
        ..Question::yes_no(None, "Try the backup region?")
    };
    ask(&mut f, "q1", failover);
    f.app.event(EventMsg::SecretRequest(SecretRequestEvent {
        question_id: "q2".into(),
        prompt: "tok PIN".into(),
    }));
    f.screen();
    // The mode answers the first; the second still waits.
    f.app
        .event(EventMsg::QuestionResolved(QuestionResolvedEvent {
            question_id: "q1".into(),
            by: Some("auto".into()),
        }));
    f.clock += tabtitle::BLINK;
    f.screen();
    // The engine stops waiting for the second: nothing waits.
    f.app
        .event(EventMsg::QuestionResolved(QuestionResolvedEvent {
            question_id: "q2".into(),
            by: None,
        }));
    f.screen();
    assert_eq!(
        titles(&f),
        ["✳ install httpx", ASKS, ASKS_WHITE, "✳ install httpx"]
    );
}

/// An idle chat whose box waits (`/up`'s question) draws a frame when
/// the mark changes, and none for the title once nothing waits; a chat
/// that did not turn the title on draws none for it.
#[test]
fn a_waiting_box_schedules_the_next_mark() {
    let mut f = fixture(60, 12);
    f.app.tab_title(Encoding::Unicode);
    ask(&mut f, "q1", Question::yes_no(None, "go?"));
    f.screen();
    let since = f.clock;
    f.clock += GUARD + Duration::from_millis(1);
    f.screen();
    assert_eq!(f.app.next_frame(f.clock), Some(since + tabtitle::BLINK));
    f.clock = since + tabtitle::BLINK;
    f.screen();
    assert_eq!(f.app.next_frame(f.clock), Some(since + tabtitle::BLINK * 2));
    f.key(KeyCode::Char('n'));
    f.screen();
    assert_eq!(f.app.next_frame(f.clock), None);

    let mut f = fixture(60, 12);
    ask(&mut f, "q1", Question::yes_no(None, "go?"));
    f.screen();
    f.clock += GUARD + Duration::from_millis(1);
    f.screen();
    assert_eq!(f.app.next_frame(f.clock), None);
    assert_eq!(titles(&f), Vec::<String>::new());
}

/// The hostile corpus as the chat's name: the title written is the
/// cleaned name and nothing else reaches the terminal.
#[test]
fn a_hostile_title_is_cleaned_before_the_tab_shows_it() {
    for text in CORPUS {
        let mut f = fixture(72, 8);
        f.app.tab_title(Encoding::Unicode);
        f.app.event(EventMsg::TitleChanged(TitleChangedEvent {
            title: (*text).into(),
        }));
        f.screen();
        let want = tabtitle::title(Some(text), tabtitle::State::Idle, Encoding::Unicode);
        assert!(!want.chars().any(char::is_control), "{text:?}: {want:?}");
        assert_eq!(titles(&f), std::slice::from_ref(&want), "{text:?}");
        let written =
            String::from_utf8_lossy(f.term.backend().written()).replace(&tabtitle::osc(&want), "");
        assert_eq!(
            foreign_controls(written.as_bytes()),
            Vec::<String>::new(),
            "{text:?}"
        );
    }
}

/// Enter without a ready pod (kb d041): the engine refuses the line, and
/// it is back in the input box, ahead of anything typed since; nothing of
/// it is in the transcript but the reason.
#[test]
fn a_refused_line_goes_back_into_the_input_box() {
    let mut f = fixture(70, 8);
    f.type_text("what is 2+2");
    f.key(KeyCode::Enter);
    assert_eq!(
        f.ops(),
        [Op::UserTurn {
            text: "what is 2+2".into(),
            images: Vec::new(),
        }]
    );
    f.type_text("and");
    f.app
        .event(EventMsg::TurnRefused(viy_protocol::TurnRefusedEvent {
            text: "what is 2+2".into(),
            message: "no pod is running: /up starts one.".into(),
            images: Vec::new(),
        }));
    let screen = f.screen();
    assert!(
        screen.contains(&"no pod is running: /up starts one.".to_string()),
        "{screen:#?}"
    );
    assert!(
        !screen.iter().any(|l| l.starts_with("you ›")),
        "{screen:#?}"
    );
    assert!(screen.contains(&"› what is 2+2".to_string()), "{screen:#?}");
    assert!(screen.contains(&"  and▮".to_string()), "{screen:#?}");
    // Nothing is queued any more.
    assert!(!f.screen().last().unwrap().contains("queued"));
}

/// Ctrl-C with no turn stops a pod command running beside the chat; only
/// with nothing running does it close the chat.
#[test]
fn ctrl_c_stops_pod_work_before_it_closes_the_chat() {
    let mut f = fixture(70, 8);
    let up = BackgroundTask::Pod {
        command: "up".into(),
        job: 1,
    };
    let background = |state| {
        EventMsg::Background(BackgroundEvent {
            task: up.clone(),
            state,
            progress: None,
        })
    };
    f.app.event(background(BackgroundState::Started));
    assert!(f.screen().last().unwrap().contains("⟳ /up"));
    f.ctrl('c');
    assert_eq!(f.ops(), [Op::Interrupt]);
    f.app.event(background(BackgroundState::Failed));
    f.ctrl('c');
    assert_eq!(f.ops(), [Op::Shutdown]);
}

/// Lines refused one after another come back in the order they were sent,
/// ahead of what was typed since.
#[test]
fn refused_lines_come_back_in_order() {
    let mut f = fixture(70, 10);
    for line in ["first", "second"] {
        f.type_text(line);
        f.key(KeyCode::Enter);
    }
    f.type_text("third");
    let refused = |text: &str| {
        EventMsg::TurnRefused(viy_protocol::TurnRefusedEvent {
            text: text.into(),
            message: "no pod is running: /up starts one.".into(),
            images: Vec::new(),
        })
    };
    f.app.event(refused("first"));
    f.app.event(refused("second"));
    assert_eq!(f.app.composer.text(), "first\nsecond\nthird");
}

/// Ctrl-C while a line is admitted (sent, not started) stops it, and the
/// line comes back to the input box.
#[test]
fn ctrl_c_while_a_line_is_admitted_gives_it_back() {
    let mut f = fixture(70, 8);
    f.type_text("hello");
    f.key(KeyCode::Enter);
    f.ops();
    f.ctrl('c');
    assert_eq!(f.ops(), [Op::Interrupt]);
    f.app
        .event(EventMsg::TurnAborted(viy_protocol::TurnAbortedEvent {
            turn_id: "1".into(),
            reason: viy_protocol::TurnAbortReason::Interrupted,
        }));
    assert_eq!(f.app.composer.text(), "hello");
    assert!(!f.screen().iter().any(|l| l.contains("interrupted")));
}

/// A draft taller than the screen shows the rows around the cursor: the
/// footer stays (a pasted 268 KB message pushed it off, seen live).
#[test]
fn a_tall_draft_leaves_the_footer_on_screen() {
    let mut f = fixture(60, 10);
    f.app.event(EventMsg::EffortChanged(EffortChangedEvent {
        effort: "medium".into(),
        backend: None,
        profile: None,
        model: None,
    }));
    let draft: Vec<String> = (1..=100).map(|n| format!("line {n}")).collect();
    f.app.composer.set_text(&draft.join("\n"));
    let screen = f.screen();
    assert_eq!(
        screen.last().map(String::as_str),
        Some("effort medium"),
        "{screen:#?}"
    );
    // The cursor, at the end, is on screen with the last rows.
    assert!(
        screen.iter().any(|l| l.contains("line 100▮")),
        "{screen:#?}"
    );
}

/// The centipede header (CHAT_HEADER): first in the transcript, at the
/// top of the screen, and first again after a repaint.
#[test]
fn the_header_tops_the_transcript_and_survives_a_repaint() {
    let mut f = fixture(80, 40);
    let header = crate::header::Header {
        colors: crate::header::Colors::True,
        version: "0.1.0".into(),
        directory: "~/project".into(),
        ghost: false,
        art: true,
        dissolve: 0,
    };
    f.app.header(header.clone());
    let screen = f.screen();
    let art: Vec<String> = header
        .lines(80)
        .iter()
        .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
        .collect();
    assert!(art.len() > 3);
    assert_eq!(art[art.len() - 2], "  >_ viy (v0.1.0)");
    assert_eq!(art[art.len() - 1], "     ~/project");
    assert_eq!(screen[..art.len()], art[..], "{screen:#?}");
    f.app.event(EventMsg::HistoryRewritten(
        viy_protocol::HistoryRewrittenEvent {
            reason: viy_protocol::RewriteReason::New,
            items: vec![],
        },
    ));
    assert_eq!(f.screen()[..art.len()], art[..]);
    assert!(matches!(f.app.cells[0], Cell::Header(_)));
}

/// The header's art, as Codex's welcome logo: shown on a chat nothing has
/// been sent in while the input box is empty, dissolved within 0.25 s of
/// anything being typed and back the same way in reverse when the box is
/// cleared, even halfway through, gone for good
/// once a message is sent. The title and directory stay at the top
/// throughout.
#[test]
fn typing_hides_the_headers_art_and_a_message_ends_it() {
    let mut f = fixture(160, 40);
    let header = crate::header::Header {
        colors: crate::header::Colors::True,
        version: "0.1.0".into(),
        directory: "~/project".into(),
        ghost: true,
        art: true,
        dissolve: 0,
    };
    f.app.header(header);
    let drawn = |screen: &[String]| screen[3..14].iter().any(|row| !row.trim().is_empty());
    let screen = f.screen();
    assert_eq!(screen[0], "  >_ viy (v0.1.0)");
    assert!(drawn(&screen), "{screen:#?}");
    // Braille dots on screen in the art's rows.
    let dots = |screen: &[String]| -> u32 {
        screen[3..14]
            .iter()
            .flat_map(|row| row.chars())
            .filter_map(|c| u32::from(c).checked_sub(0x2800).filter(|&d| d <= 0xff))
            .map(u32::count_ones)
            .sum()
    };
    let whole = dots(&screen);
    f.type_text("h");
    let screen = f.screen();
    assert_eq!(screen[0], "  >_ viy (v0.1.0)");
    assert_eq!(dots(&screen), whole, "{screen:#?}");
    // Halfway through, some of the dots are gone, not all.
    f.clock += Duration::from_millis(125);
    let half = dots(&f.screen());
    assert!(
        half > whole / 4 && half < whole * 3 / 4,
        "{half} of {whole}"
    );
    assert!(f.app.next_frame(f.clock).is_some());
    f.clock += Duration::from_millis(125);
    let screen = f.screen();
    assert_eq!(screen[0], "  >_ viy (v0.1.0)");
    assert!(!drawn(&screen), "{screen:#?}");
    assert!(f.app.art_moved.is_none());
    // Cleared, it comes back: halfway, then whole.
    f.key(KeyCode::Backspace);
    assert!(!drawn(&f.screen()));
    f.clock += Duration::from_millis(125);
    let back = dots(&f.screen());
    assert!(
        back > whole / 4 && back < whole * 3 / 4,
        "{back} of {whole}"
    );
    f.clock += Duration::from_millis(125);
    assert_eq!(dots(&f.screen()), whole);
    assert!(f.app.art_moved.is_none());
    // Typed and cleared halfway, it turns back from where it was.
    f.type_text("h");
    f.screen();
    f.clock += Duration::from_millis(125);
    let turned = dots(&f.screen());
    f.key(KeyCode::Backspace);
    let screen = f.screen();
    let more = dots(&screen);
    assert!(
        more >= turned && more < whole,
        "{turned}, then {more} of {whole}"
    );
    f.clock += Duration::from_millis(100);
    f.screen();
    assert_eq!(dots(&f.screen()), whole);
    f.app.event(started("hello"));
    let screen = f.screen();
    assert_eq!(screen[0], "  >_ viy (v0.1.0)");
    assert!(
        !screen.iter().any(|row| row.contains('\u{28ff}')),
        "{screen:#?}"
    );
}

#[test]
fn a_command_or_a_notice_ends_the_headers_art_too() {
    let ghost = || crate::header::Header {
        colors: crate::header::Colors::True,
        version: "0.1.0".into(),
        directory: "~/project".into(),
        ghost: true,
        art: true,
        dissolve: 0,
    };
    let drawn = |screen: &[String]| screen[3..14].iter().any(|row| !row.trim().is_empty());
    // A command sent hides the art before its answer comes.
    let mut f = fixture(160, 40);
    f.app.header(ghost());
    assert!(drawn(&f.screen()));
    f.type_text("/status");
    f.key(KeyCode::Enter);
    let screen = f.screen();
    assert!(
        !screen.iter().any(|row| row.contains('\u{28ff}')),
        "{screen:#?}"
    );
    // A notice in the transcript hides it as well.
    let mut f = fixture(160, 40);
    f.app.header(ghost());
    f.app.event(notice("no pod is running"));
    let screen = f.screen();
    assert!(
        screen.iter().any(|row| row.contains("no pod is running")),
        "{screen:#?}"
    );
    assert!(
        !screen.iter().any(|row| row.contains('\u{28ff}')),
        "{screen:#?}"
    );
}
