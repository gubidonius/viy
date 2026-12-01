use pretty_assertions::assert_eq;
use viy_protocol::QuestionKind;

use super::*;

fn auto() -> &'static Mode {
    get("auto").unwrap()
}

fn yolo() -> &'static Mode {
    get("yolo").unwrap()
}

/// A name rpctl's table uses, as viy calls it: its auto-yes is viy's auto
/// (kb d200).
fn renamed(rp: &str) -> String {
    rp.replace("auto-yes", "auto")
}

// rpctl tests/test_modes.py CarouselTests, ported (the chat's parts are in
// viy-agent's engine and command tests).

#[test]
fn wraps_around_in_list_order() {
    let mut m = DEFAULT;
    let mut seen = Vec::new();
    for _ in 0..MODES.len() {
        seen.push(m.name);
        m = after(m);
    }
    assert_eq!(seen, MODES.iter().map(|x| x.name).collect::<Vec<_>>());
    assert_eq!(m, DEFAULT);
}

/// kb d200 (amended the same day): Shift+Tab steps from auto into yolo and
/// from yolo back to normal.
#[test]
fn yolo_comes_after_auto_in_the_carousel() {
    assert_eq!(
        MODES.iter().map(|m| m.name).collect::<Vec<_>>(),
        ["normal", "auto", "yolo"]
    );
    assert_eq!(after(auto()), yolo());
    assert_eq!(after(yolo()), DEFAULT);
    assert_eq!(
        yolo().line(),
        "⏵⏵ yolo -- says yes to every approval question, untrusted text in the chat or not: \
         commands outside the sandbox, writes to the client's own files, and what could send \
         data to any host (shift+tab to cycle)"
    );
}

/// kb d200: viy-config lets a project's config only step down this list,
/// so it must hold the modes from the fewest yeses to the most.
#[test]
fn the_config_ranks_the_modes_in_this_order() {
    let names: Vec<&str> = MODES.iter().map(|m| m.name).collect();
    assert_eq!(names, viy_config::config::CHAT_MODES_BY_YES);
    for pair in MODES.windows(2) {
        for k in pair[0].auto_yes {
            assert!(pair[1].auto_yes.contains(k), "{} {k:?}", pair[1].name);
        }
    }
}

/// kb d200: yolo says yes to every kind, to a question that always waits
/// too (an escalation, kb d195; what could send data out under untrusted
/// text, kb d196); a question without a kind still waits.
#[test]
fn yolo_answers_every_question_with_a_kind() {
    for k in KINDS {
        let mut q = Question::yes_no(Some(k), "  run it?");
        assert!(yolo().answers_question(&q), "{k:?}");
        q.always_waits = true;
        assert!(yolo().answers_question(&q), "{k:?}, always waits");
        assert!(!auto().answers_question(&q), "{k:?}, always waits");
    }
    assert!(!yolo().answers(None));
    assert!(!yolo().answers_question(&Question::yes_no(None, "  read-write?")));
    assert!(!yolo().answers_question(&Question::yes_no_cancel("  put them back?")));
}

#[test]
fn kinds_are_known() {
    for m in &MODES {
        for k in m.auto_yes {
            assert!(KINDS.contains(k), "{}", m.name);
        }
    }
}

#[test]
fn auto_yes_covers_the_internet() {
    for k in [
        QuestionKind::Network,
        QuestionKind::Fetch,
        QuestionKind::Remote,
    ] {
        assert!(auto().answers(Some(k)), "{k:?}");
    }
}

#[test]
fn auto_yes_keeps_asking_about_client_files_and_the_host() {
    for k in [QuestionKind::ProtectedWrite, QuestionKind::Unsandboxed] {
        assert!(!auto().answers(Some(k)), "{k:?}");
    }
    assert!(!auto().answers(None), "a question without a kind waits");
}

#[test]
fn names_are_found_case_and_spaces_ignored() {
    assert_eq!(get("Auto "), Some(auto()));
    assert_eq!(get(" YOLO"), Some(yolo()));
    assert_eq!(get(" normal"), Some(DEFAULT));
    // rpctl's name is no mode: it would start the mode CHAT_MODE=auto-yes
    // meant, or one that answers more (kb d200).
    assert_eq!(get("auto-yes"), None);
    assert_eq!(get("bogus"), None);
    assert_eq!(get(""), None);
}

#[test]
fn lines_and_kind_words_are_rps() {
    assert_eq!(
        DEFAULT.line(),
        "normal -- every question waits for your answer (shift+tab to cycle)"
    );
    assert!(
        auto()
            .line()
            .starts_with("⏵⏵ auto -- says yes to destructive commands")
    );
    assert_eq!(kind_words(QuestionKind::SecretRead), "secret read");
    assert_eq!(kind_words(QuestionKind::ProtectedWrite), "protected write");
}

/// The table equals rpctl's modes.py (the `chat/modes` fixture): kinds,
/// names, labels, blurbs, what each answers, `get` and `after`, with
/// rpctl's auto-yes called auto and yolo viy's own (kb d200). rp's ANSI
/// colour (yellow for auto-yes) is the UI's (viy-term's footer).
#[test]
fn the_table_is_rpctls() {
    let fixture = viy_testkit::fixtures::load("chat/modes").unwrap();
    let case = fixture.case("modes").unwrap();
    let name = |k: &QuestionKind| serde_json::to_value(k).unwrap();
    assert_eq!(
        KINDS.iter().map(name).collect::<Vec<_>>(),
        case["kinds"].as_array().unwrap().clone()
    );
    let theirs = case["modes"].as_array().unwrap();
    assert_eq!(theirs.len() + 1, MODES.len());
    assert_eq!(MODES.last(), Some(yolo()));
    for (m, t) in MODES.iter().zip(theirs) {
        assert_eq!(m.name, renamed(t["name"].as_str().unwrap()));
        assert_eq!(m.label, renamed(t["label"].as_str().unwrap()));
        assert!(!m.answers_waiting, "{}", m.name);
        // viy's auto also says what always waits (kb d196).
        let blurb = t["blurb"].as_str().unwrap().to_string();
        let blurb = if m.name == "auto" {
            blurb
                + ", and so does what could send data to a host nobody trusted once untrusted \
                   text is in the chat"
        } else {
            blurb
        };
        assert_eq!(m.blurb, blurb);
        let ours: Vec<_> = KINDS
            .iter()
            .filter(|k| m.auto_yes.contains(k))
            .map(name)
            .collect();
        assert_eq!(&ours, t["auto_yes"].as_array().unwrap(), "{}", m.name);
    }
    assert_eq!(DEFAULT.name, case["default"]);
    for pair in case["get"].as_array().unwrap() {
        let got = get(&renamed(&pair[0].as_str().unwrap().to_lowercase())).map(|m| m.name);
        assert_eq!(
            got.map(str::to_string),
            pair[1].as_str().map(renamed),
            "{}",
            pair[0]
        );
    }
    // rp's carousel with yolo between its last mode and its first.
    for pair in case["after"].as_array().unwrap() {
        let m = get(&renamed(pair[0].as_str().unwrap())).unwrap();
        let next = renamed(pair[1].as_str().unwrap());
        if after(m) == yolo() {
            assert_eq!(after(yolo()).name, next);
        } else {
            assert_eq!(after(m).name, next);
        }
    }
}

/// kb d196: a question that always waits is answered by no mode but yolo
/// (kb d200), whatever its kind; otherwise the kind decides as before.
#[test]
fn a_question_that_always_waits_is_answered_by_no_mode() {
    let mut q = Question::yes_no(Some(QuestionKind::Fetch), "  read it?");
    assert!(auto().answers_question(&q));
    assert!(!DEFAULT.answers_question(&q));
    q.always_waits = true;
    for m in &MODES {
        assert_eq!(m.answers_question(&q), m.name == "yolo", "{}", m.name);
    }
}
