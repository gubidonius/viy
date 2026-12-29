//! The chat's terminal UI under a pseudo-terminal (ui-plan 13): the real
//! binary (`viy dev chat`) against the scripted model server, keys in,
//! screen out through a recording vt100 emulator.

use std::process::Command;
use std::time::Duration;

use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;
use viy_testkit::hostile::CORPUS;
use viy_testkit::hostile::foreign_controls;
use viy_testkit::mock_llm::MockLlm;
use viy_testkit::pty::Pty;
use viy_testkit::pty::wait_exit;
use viy_testkit::scratch::ScratchDir;
use viy_testkit::screen::dump;

const ROWS: u16 = 40;
const COLS: u16 = 100;

/// A paste holding OSC 52 and a bidi override, sent; an answer and its
/// reasoning holding the whole corpus, and a hostile title: all of it is on
/// the screen as visible symbols, the terminal saw only viy's own
/// sequences, the tab title only ever the chat's name cleaned, nothing
/// touched the clipboard, the model got the paste unchanged, and the
/// terminal, its title too, is given back at the end.
#[test]
fn hostile_text_from_the_paste_and_the_model_is_shown_and_does_nothing() {
    let answer = format!("{}\n\nend of the answer", CORPUS.concat());
    let script = json!({
        "name": "hostile-text",
        "max_model_len": 65536,
        "responses": [
            {"stream": [
                {"reasoning": CORPUS.concat()},
                {"content": answer},
            ]},
            {"message": "Hostile \u{1b}]0;retitled\u{7} chat \u{202e}txt.exe"},
        ],
    });
    let mock = MockLlm::start(&script).unwrap();
    let scratch = ScratchDir::new("ui-pty").unwrap();
    let pty = Pty::open(ROWS, COLS).unwrap();
    let mut child = pty
        .spawn(
            Command::new(env!("CARGO_BIN_EXE_viy"))
                .args(["dev", "chat", "--url", &mock.uri(), "--dir"])
                .arg(scratch.path())
                .env("VLLM_API_KEY", "fake-key"),
        )
        .unwrap();
    pty.wait_for("the input box", |s| {
        s.alternate_screen() && s.contents().contains("› ")
    });

    let pasted = "look \u{1b}]52;c;aGk=\u{7} at invoice_\u{202e}fdp.exe";
    pty.send(format!("\x1b[200~{pasted}\x1b[201~").as_bytes())
        .unwrap();
    pty.wait_for("the paste in the input", |s| {
        s.contents()
            .contains("› look ␛]52;c;aGk=␇ at invoice_<U+202E>fdp.exe")
    });
    pty.send(b"\r").unwrap();
    pty.wait_for("the answer and the title", |s| {
        let text = s.contents();
        text.contains("end of the answer") && text.contains("Hostile ␛]0;retitled␇ chat")
    });
    pty.wait_for("the title in the tab", |_| {
        own_titles(&pty.bytes()).0.last().map(String::as_str)
            == Some("✳ Hostile ]0;retitled chat txt.exe")
    });
    pty.with_screen(|parser| {
        let screen = parser.screen();
        let shown = dump(screen);
        assert_eq!(foreign(parser), Vec::<String>::new(), "{shown}");
        let text = screen.contents();
        assert!(
            text.contains("you › look ␛]52;c;aGk=␇ at invoice_<U+202E>fdp.exe"),
            "{shown}"
        );
        assert!(
            screen.alternate_screen() && screen.bracketed_paste(),
            "{shown}"
        );
    });
    let (titles, rest) = own_titles(&pty.bytes());
    assert_eq!(foreign_controls(&rest), Vec::<String>::new());
    // The titles between (the first message as the name, the spinner)
    // may fall between two frames: the mock answers at once.
    assert_eq!(titles[0], "✳ viy chat");
    for title in &titles {
        assert!(
            !title
                .chars()
                .any(|c| c.is_control() || ('\u{202a}'..='\u{202e}').contains(&c)),
            "{title:?}"
        );
    }
    // The engine sent what was pasted, not what the screen shows.
    let asked = mock.requests();
    let last_user = asked
        .iter()
        .filter_map(|r| r.body.as_ref())
        .find(|b| b["stream"] == Value::Bool(true))
        .and_then(|b| b["messages"].as_array())
        .and_then(|m| m.iter().rev().find(|m| m["role"] == "user"))
        .map(|m| m["content"].clone());
    assert_eq!(last_user, Some(Value::String(pasted.into())));

    // Ctrl-D closes the chat and gives the terminal back.
    pty.send(b"\x04").unwrap();
    let status = wait_exit(&mut child).unwrap();
    assert!(status.success(), "{status}");
    // The child has exited, but the reader thread may not have read its
    // last bytes yet.
    pty.wait_for("the terminal given back", |s| {
        !s.alternate_screen()
            && !s.bracketed_paste()
            && s.mouse_protocol_mode() == vt100::MouseProtocolMode::None
    });
    pty.with_screen(|parser| {
        assert_eq!(foreign(parser), Vec::<String>::new());
    });
    // The shell's title saved once and given back, last.
    let bytes = pty.bytes();
    let at = |seq: &[u8]| bytes.windows(seq.len()).rposition(|w| w == seq);
    let count = |seq: &[u8]| bytes.windows(seq.len()).filter(|w| *w == seq).count();
    assert_eq!((count(PUSH), count(POP)), (1, 1));
    assert!(at(POP) > at(b"\x1b]0;"));
    assert!(pty.cooked());
}

/// Saves and gives back the shell's title.
const PUSH: &[u8] = b"\x1b[22;0t";
const POP: &[u8] = b"\x1b[23;0t";

/// What the emulator noted beyond the cells, but the tab title viy set:
/// OSC 0 sets the icon name and the title, and the title stack is xterm's
/// window manipulation, which vt100 does not handle.
fn foreign(parser: &vt100::Parser<viy_testkit::screen::Recorder>) -> Vec<String> {
    let mut seen = parser.callbacks().foreign();
    // viy's own question at start, once: the terminal's default colours
    // (OSC 10 and 11, each ended by ST) and DA1 (crates/viy-term/src/palette.rs).
    let probe = [
        "osc [\"10\", \"?\"]",
        "escape None None '\\\\'",
        "osc [\"11\", \"?\"]",
        "escape None None '\\\\'",
        "csi [[0]] c",
    ];
    if let Some(at) = seen.windows(probe.len()).position(|w| w == probe) {
        seen.drain(at..at + probe.len());
    }
    seen.into_iter()
        .filter(|e| {
            !(e.starts_with("title ")
                || e.starts_with("icon name ")
                || e.starts_with("osc [\"0\",")
                || e == "csi [[22], [0]] t"
                || e == "csi [[23], [0]] t")
        })
        .collect()
}

/// The tab titles viy wrote, in order, and the bytes without them,
/// without the title stack, the colour question and the kitty keyboard
/// flags' push and pop (kb d153).
fn own_titles(bytes: &[u8]) -> (Vec<String>, Vec<u8>) {
    let text = String::from_utf8_lossy(bytes).into_owned();
    let mut titles = Vec::new();
    let mut rest = String::new();
    let mut parts = text.split("\x1b]0;");
    rest.push_str(parts.next().unwrap_or_default());
    for part in parts {
        let (title, after) = part.split_once('\x07').unwrap_or((part, ""));
        titles.push(title.to_string());
        rest.push_str(after);
    }
    let rest = rest
        .replace("\x1b[22;0t", "")
        .replace("\x1b[23;0t", "")
        .replacen(viy_term::palette::QUESTION, "", 1)
        .replace("\x1b[>5u", "")
        .replace("\x1b[<1u", "");
    (titles, rest.into_bytes())
}

/// `viy dev chat` on `mock`'s server in `dir`, under `pty`, with the input
/// box drawn.
fn open_chat(pty: &Pty, mock: &MockLlm, dir: &std::path::Path) -> viy_testkit::pty::Spawned {
    let child = pty
        .spawn(
            Command::new(env!("CARGO_BIN_EXE_viy"))
                .args(["dev", "chat", "--url", &mock.uri(), "--dir"])
                .arg(dir)
                .env("VLLM_API_KEY", "fake-key"),
        )
        .unwrap();
    pty.wait_for("the input box", |s| {
        s.alternate_screen() && s.contents().contains("› ")
    });
    child
}

/// A server that answers one turn with `answer` and titles the chat.
fn one_turn(answer: &str) -> MockLlm {
    MockLlm::start(&json!({
        "name": "one-turn",
        "max_model_len": 65536,
        "responses": [
            {"stream": [{"content": answer}]},
            {"message": "A title"},
        ],
    }))
    .unwrap()
}

/// The last user message of the first streamed request `mock` saw.
fn sent(mock: &MockLlm) -> Option<String> {
    mock.requests()
        .iter()
        .filter_map(|r| r.body.as_ref())
        .find(|b| b["stream"] == Value::Bool(true))
        .and_then(|b| b["messages"].as_array().cloned())
        .and_then(|m| m.iter().rev().find(|m| m["role"] == "user").cloned())
        .and_then(|m| m["content"].as_str().map(str::to_string))
}

/// Types `keys` as one write, then Enter 300 ms later (past the paste-burst
/// window), and waits for the answer; returns what the model got.
fn send_and_answer(pty: &Pty, mock: &MockLlm, keys: &[u8]) -> Option<String> {
    pty.send(keys).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(300));
    pty.send(b"\r").unwrap();
    pty.wait_for("the answer", |s| s.contents().contains("the answer"));
    sent(mock)
}

/// Ctrl-D at the empty input closes the chat and gives the terminal back.
fn close(pty: &Pty, mut child: viy_testkit::pty::Spawned) {
    pty.send(b"\x04").unwrap();
    let status = wait_exit(&mut child).unwrap();
    assert!(status.success(), "{status}");
    pty.wait_for("the terminal given back", |s| !s.alternate_screen());
}

/// A multi-line paste is one input: a pasted "A\nB" (newlines sent as `\r`) is
/// one message, sent by the Enter after it.
#[test]
fn a_bracketed_multiline_paste_is_one_message() {
    let mock = one_turn("the answer");
    let dir = ScratchDir::new("ui-paste").unwrap();
    let pty = Pty::open(ROWS, COLS).unwrap();
    let child = open_chat(&pty, &mock, dir.path());
    let got = send_and_answer(&pty, &mock, b"\x1b[200~AAAA AAA\rBBBBB\x1b[201~");
    assert_eq!(got.as_deref(), Some("AAAA AAA\nBBBBB"));
    close(&pty, child);
}

/// Ctrl-J (`\n`) adds a line; only Enter (`\r`) sends.
#[test]
fn ctrl_j_inserts_a_newline() {
    let mock = one_turn("the answer");
    let dir = ScratchDir::new("ui-ctrl-j").unwrap();
    let pty = Pty::open(ROWS, COLS).unwrap();
    let child = open_chat(&pty, &mock, dir.path());
    let got = send_and_answer(&pty, &mock, b"AAAA\nBBBB");
    assert_eq!(got.as_deref(), Some("AAAA\nBBBB"));
    close(&pty, child);
}

/// A terminal without bracketed paste types a paste as keys: its `\r`s
/// arrive as Enter within the burst and stay newlines.
#[test]
fn a_keystroke_paste_is_one_message() {
    let mock = one_turn("the answer");
    let dir = ScratchDir::new("ui-burst").unwrap();
    let pty = Pty::open(ROWS, COLS).unwrap();
    let child = open_chat(&pty, &mock, dir.path());
    let got = send_and_answer(&pty, &mock, b"line one\rline two\rline three");
    assert_eq!(got.as_deref(), Some("line one\nline two\nline three"));
    close(&pty, child);
}

/// What was sent is in the project's history after the chat closes: the
/// next chat in that project brings it back with Up.
#[test]
fn the_history_outlives_the_chat() {
    let dir = ScratchDir::new("ui-history").unwrap();
    let mock = one_turn("the answer");
    let pty = Pty::open(ROWS, COLS).unwrap();
    let child = open_chat(&pty, &mock, dir.path());
    send_and_answer(&pty, &mock, b"remember this");
    close(&pty, child);
    // The chat marked the folder as `viy init` does (kb d118).
    assert_eq!(
        std::fs::read_to_string(dir.path().join(".viy").join(".gitignore")).unwrap(),
        "history\n"
    );

    let mock = one_turn("unused");
    let pty = Pty::open(ROWS, COLS).unwrap();
    let child = open_chat(&pty, &mock, dir.path());
    pty.send(b"\x1b[A").unwrap();
    pty.wait_for("the recalled message", |s| {
        s.contents().contains("› remember this")
    });
    pty.send(b"\x03").unwrap();
    close(&pty, child);
}

/// The content parts of the last user message of the first streamed
/// request `mock` saw, as text.
fn sent_parts(mock: &MockLlm) -> Vec<String> {
    let user = mock
        .requests()
        .iter()
        .filter_map(|r| r.body.as_ref())
        .find(|b| b["stream"] == Value::Bool(true))
        .and_then(|b| b["messages"].as_array().cloned())
        .and_then(|m| m.iter().rev().find(|m| m["role"] == "user").cloned())
        .unwrap_or_default();
    match &user["content"] {
        Value::String(s) => vec![s.clone()],
        Value::Array(parts) => parts
            .iter()
            .filter_map(|p| p["text"].as_str().map(str::to_string))
            .collect(),
        _ => Vec::new(),
    }
}

/// kb d149: a `!` typed by a person runs in the chat's folder and its
/// output goes with the next message; the same text pasted is a message.
#[test]
fn a_typed_bang_runs_the_command_and_the_next_message_carries_it() {
    let mock = one_turn("the answer");
    let dir = ScratchDir::new("ui-bang").unwrap();
    let pty = Pty::open(ROWS, COLS).unwrap();
    let child = pty
        .spawn(
            Command::new(env!("CARGO_BIN_EXE_viy"))
                .args(["dev", "chat", "--url", &mock.uri(), "--dir"])
                .arg(dir.path())
                .env("VLLM_API_KEY", "fake-key")
                .env("SHELL", "/bin/sh"),
        )
        .unwrap();
    pty.wait_for("the input box", |s| {
        s.alternate_screen() && s.contents().contains("› ")
    });
    pty.send(b"!").unwrap();
    pty.wait_for("the shell prompt", |s| {
        s.contents().contains("shell: the model sees the output")
    });
    std::thread::sleep(std::time::Duration::from_millis(100));
    pty.send(b"echo made > made.txt; echo shown-$((40+2))")
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(300));
    pty.send(b"\r").unwrap();
    pty.wait_for("the output", |s| s.contents().contains("└ shown-42"));
    assert_eq!(
        std::fs::read_to_string(dir.path().join("made.txt")).unwrap(),
        "made\n"
    );
    send_and_answer(&pty, &mock, b"what did it print");
    let parts = sent_parts(&mock);
    assert_eq!(parts.len(), 2, "{parts:?}");
    assert!(
        parts[0].starts_with(
            "<user_shell_command>\n<command>\necho made > made.txt; echo shown-$((40+2))\n\
             </command>\n<result>\nExit code: 0\n"
        ),
        "{parts:?}"
    );
    assert!(parts[0].contains("\nshown-42\nUNTRUSTED "), "{parts:?}");
    assert_eq!(parts[1], "what did it print");
    close(&pty, child);
}

#[test]
fn a_pasted_bang_is_a_message_and_runs_nothing() {
    let mock = one_turn("the answer");
    let dir = ScratchDir::new("ui-bang-paste").unwrap();
    let pty = Pty::open(ROWS, COLS).unwrap();
    let child = open_chat(&pty, &mock, dir.path());
    let got = send_and_answer(&pty, &mock, b"\x1b[200~!echo pasted > ran.txt\x1b[201~");
    assert_eq!(got.as_deref(), Some("!echo pasted > ran.txt"));
    assert!(!dir.path().join("ran.txt").exists());
    close(&pty, child);
}

/// A drag over the answer copies its text, and only its text (kb d150).
/// With no desktop to reach (no DISPLAY, nor tmux or ssh), the copy goes
/// to the terminal as OSC 52: the terminal's clipboard gets it once, and
/// the footer says it was sent.
#[test]
fn a_drag_copies_the_answer_to_the_terminals_clipboard() {
    use base64::Engine;
    let answer = "the answer is forty-two\nand a second line";
    let mock = one_turn(answer);
    let dir = ScratchDir::new("ui-select").unwrap();
    let pty = Pty::open(ROWS, COLS).unwrap();
    let child = pty
        .spawn(
            Command::new(env!("CARGO_BIN_EXE_viy"))
                .args(["dev", "chat", "--url", &mock.uri(), "--dir"])
                .arg(dir.path())
                .env("VLLM_API_KEY", "fake-key")
                .env_remove("DISPLAY")
                .env_remove("WAYLAND_DISPLAY")
                .env_remove("TMUX")
                .env_remove("TMUX_PANE")
                .env_remove("SSH_TTY")
                .env_remove("SSH_CONNECTION"),
        )
        .unwrap();
    pty.wait_for("the input box", |s| {
        s.alternate_screen() && s.contents().contains("› ")
    });
    send_and_answer(&pty, &mock, b"hello");
    pty.wait_for("the whole answer", |s| {
        s.contents().contains("and a second line")
    });
    let (first, last) = pty.with_screen(|parser| {
        let rows = viy_testkit::screen::rows(parser.screen());
        let at = |text: &str| rows.iter().position(|r| r.starts_with(text)).unwrap();
        (at("the answer is"), at("and a second line"))
    });
    // SGR mouse reports, 1-based: press at the answer's first cell, drag
    // through the rows, release on its last char.
    let (top, bottom) = (first + 1, last + 1);
    let end = "and a second line".len();
    pty.send(format!("\x1b[<0;1;{top}M").as_bytes()).unwrap();
    pty.send(format!("\x1b[<32;8;{top}M").as_bytes()).unwrap();
    pty.send(format!("\x1b[<32;{end};{bottom}M").as_bytes())
        .unwrap();
    pty.send(format!("\x1b[<0;{end};{bottom}m").as_bytes())
        .unwrap();
    let chars = answer.chars().count();
    pty.wait_for("the copy said", |s| {
        s.contents()
            .contains(&format!("sent {chars} chars to the terminal"))
    });
    let encoded = base64::engine::general_purpose::STANDARD.encode(answer);
    pty.with_screen(|parser| {
        let shown = dump(parser.screen());
        assert_eq!(
            foreign(parser),
            [format!("clipboard copy \"c\" {encoded:?}")],
            "{shown}"
        );
    });
    close(&pty, child);
}

/// The pinned row in the real binary (kb d203, WP 9.68): once the answer
/// pushes the message off the top, the top row pins it, and an SGR click
/// on it reads from the message, the footer counting the rows below.
#[test]
fn a_click_on_the_pinned_row_goes_back_to_the_message() {
    let answer = (1..=60)
        .map(|i| format!("para {i}"))
        .collect::<Vec<_>>()
        .join("\n\n")
        + "\n\nthe answer ends";
    let mock = one_turn(&answer);
    let dir = ScratchDir::new("ui-pinned").unwrap();
    let pty = Pty::open(ROWS, COLS).unwrap();
    let child = open_chat(&pty, &mock, dir.path());
    pty.send(b"hello").unwrap();
    std::thread::sleep(std::time::Duration::from_millis(300));
    pty.send(b"\r").unwrap();
    pty.wait_for("the answer's end, the message pinned", |s| {
        let rows = viy_testkit::screen::rows(s);
        s.contents().contains("the answer ends") && rows[0] == "you › hello"
    });
    // SGR mouse reports, 1-based: press and release on the top row.
    pty.send(b"\x1b[<0;8;1M").unwrap();
    pty.send(b"\x1b[<0;8;1m").unwrap();
    pty.wait_for("the message at the top, rows below", |s| {
        let rows = viy_testkit::screen::rows(s);
        rows[0] == "you › hello"
            && rows.iter().any(|r| r == "para 1")
            && s.contents().contains("rows (End)")
    });
    close(&pty, child);
}

/// By hand, with Xvfb and xclip, on a private X display (`:97`, so the
/// desktop's own clipboard is never touched): Ctrl+V pastes the
/// clipboard's text into the input box as a paste (its newline kept, sent
/// unchanged by Enter), and a drag over the answer puts its text on that
/// display's clipboard (kb d150, WP 9.14).
#[test]
#[ignore = "needs Xvfb and xclip"]
fn on_a_private_x_display_ctrl_v_pastes_and_a_drag_copies() {
    use std::io::Write;
    use std::process::Stdio;
    let display = ":97";
    let mut xvfb = Command::new("Xvfb")
        .args([display, "-nolisten", "tcp"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(500));
    let xclip = |args: &[&str]| {
        let mut command = Command::new("xclip");
        command.args(args).env("DISPLAY", display);
        command
    };
    let mut put = xclip(&["-selection", "clipboard"])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    put.stdin
        .take()
        .unwrap()
        .write_all(b"pasted line one\nline two")
        .unwrap();
    put.wait().unwrap();

    let mock = one_turn("the answer");
    let dir = ScratchDir::new("ui-x11").unwrap();
    let pty = Pty::open(ROWS, COLS).unwrap();
    let child = pty
        .spawn(
            Command::new(env!("CARGO_BIN_EXE_viy"))
                .args(["dev", "chat", "--url", &mock.uri(), "--dir"])
                .arg(dir.path())
                .env("VLLM_API_KEY", "fake-key")
                .env("DISPLAY", display)
                .env_remove("WAYLAND_DISPLAY")
                .env_remove("TMUX")
                .env_remove("TMUX_PANE")
                .env_remove("SSH_TTY")
                .env_remove("SSH_CONNECTION"),
        )
        .unwrap();
    pty.wait_for("the input box", |s| {
        s.alternate_screen() && s.contents().contains("› ")
    });
    // Ctrl+V.
    pty.send(b"\x16").unwrap();
    pty.wait_for("the paste in the input box", |s| {
        s.contents().contains("› pasted line one")
    });
    std::thread::sleep(std::time::Duration::from_millis(300));
    pty.send(b"\r").unwrap();
    pty.wait_for("the answer", |s| s.contents().contains("the answer"));
    assert_eq!(sent(&mock).as_deref(), Some("pasted line one\nline two"));

    let row = pty.with_screen(|parser| {
        let rows = viy_testkit::screen::rows(parser.screen());
        rows.iter()
            .position(|r| r.starts_with("the answer"))
            .unwrap()
            + 1
    });
    pty.send(format!("\x1b[<0;1;{row}M").as_bytes()).unwrap();
    pty.send(format!("\x1b[<32;6;{row}M").as_bytes()).unwrap();
    pty.send(format!("\x1b[<0;10;{row}m").as_bytes()).unwrap();
    pty.wait_for("the copy said", |s| {
        s.contents().contains("copied 10 chars")
    });
    let out = xclip(&["-o", "-selection", "clipboard"]).output().unwrap();
    assert_eq!(String::from_utf8(out.stdout).unwrap(), "the answer");
    close(&pty, child);
    // SIGTERM, so Xvfb removes its lock file.
    let _ = Command::new("kill")
        .args(["-TERM", &xvfb.id().to_string()])
        .status();
    let _ = xvfb.wait();
}

/// A 1x1 PNG, base64.
const PIXEL_PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";

/// The image URLs of the last user message of the first streamed request
/// `mock` saw.
fn sent_images(mock: &MockLlm) -> Vec<String> {
    let user = mock
        .requests()
        .iter()
        .filter_map(|r| r.body.as_ref())
        .find(|b| b["stream"] == Value::Bool(true))
        .and_then(|b| b["messages"].as_array().cloned())
        .and_then(|m| m.iter().rev().find(|m| m["role"] == "user").cloned())
        .unwrap_or_default();
    user["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| p["image_url"]["url"].as_str().map(str::to_string))
        .collect()
}

/// A file dropped on the terminal (a bracketed paste of its quoted path,
/// as GNOME Terminal sends it) attaches as `[Image #1]`, and Enter sends
/// the image with the text, byte for byte (kb d191, WP 9.48).
#[test]
fn a_dropped_image_file_goes_with_the_message() {
    use base64::Engine;
    let mock = one_turn("the answer");
    let dir = ScratchDir::new("ui-drop").unwrap();
    let shot = dir.path().join("my shot.png");
    std::fs::write(
        &shot,
        base64::engine::general_purpose::STANDARD
            .decode(PIXEL_PNG)
            .unwrap(),
    )
    .unwrap();
    let pty = Pty::open(ROWS, COLS).unwrap();
    let child = open_chat(&pty, &mock, dir.path());
    pty.send(format!("\x1b[200~'{}' \x1b[201~", shot.display()).as_bytes())
        .unwrap();
    pty.wait_for("the placeholder", |s| s.contents().contains("› [Image #1]"));
    std::thread::sleep(std::time::Duration::from_millis(100));
    send_and_answer(&pty, &mock, b"what is it");
    assert_eq!(sent_parts(&mock), ["[Image #1] what is it"]);
    assert_eq!(
        sent_images(&mock),
        [format!("data:image/png;base64,{PIXEL_PNG}")]
    );
    close(&pty, child);
}

/// By hand, with Xvfb and xclip, on a private X display (`:97`): a
/// picture on that display's clipboard (`xclip -t image/png`), with no
/// text beside it, attaches on Ctrl+V and goes with the message as PNG;
/// then a file manager's copy (`text/uri-list`, its lines ending in
/// `\r\n` as GTK writes them) attaches the file (kb d191, WP 9.48).
#[test]
#[ignore = "needs Xvfb and xclip"]
fn on_a_private_x_display_ctrl_v_attaches_the_clipboards_picture() {
    use base64::Engine;
    use std::process::Stdio;
    let display = ":97";
    let mut xvfb = Command::new("Xvfb")
        .args([display, "-nolisten", "tcp"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(500));
    let dir = ScratchDir::new("ui-x11-picture").unwrap();
    let pixel = dir.path().join("pixel.png");
    std::fs::write(
        &pixel,
        base64::engine::general_purpose::STANDARD
            .decode(PIXEL_PNG)
            .unwrap(),
    )
    .unwrap();
    let put = Command::new("xclip")
        .args(["-selection", "clipboard", "-t", "image/png", "-i"])
        .arg(&pixel)
        .env("DISPLAY", display)
        .status()
        .unwrap();
    assert!(put.success());

    let mock = one_turn("the answer");
    let pty = Pty::open(ROWS, COLS).unwrap();
    let child = pty
        .spawn(
            Command::new(env!("CARGO_BIN_EXE_viy"))
                .args(["dev", "chat", "--url", &mock.uri(), "--dir"])
                .arg(dir.path())
                .env("VLLM_API_KEY", "fake-key")
                .env("DISPLAY", display)
                .env_remove("WAYLAND_DISPLAY")
                .env_remove("TMUX")
                .env_remove("TMUX_PANE")
                .env_remove("SSH_TTY")
                .env_remove("SSH_CONNECTION"),
        )
        .unwrap();
    pty.wait_for("the input box", |s| {
        s.alternate_screen() && s.contents().contains("› ")
    });
    // Ctrl+V.
    pty.send(b"\x16").unwrap();
    pty.wait_for("the placeholder", |s| s.contents().contains("› [Image #1]"));
    let mut list = Command::new("xclip")
        .args(["-selection", "clipboard", "-t", "text/uri-list"])
        .env("DISPLAY", display)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    std::io::Write::write_all(
        &mut list.stdin.take().unwrap(),
        format!("file://{}\r\n", pixel.display()).as_bytes(),
    )
    .unwrap();
    list.wait().unwrap();
    // Past the repeat guard.
    std::thread::sleep(std::time::Duration::from_millis(400));
    pty.send(b"\x16").unwrap();
    pty.wait_for("the second placeholder", |s| {
        s.contents().contains("› [Image #1][Image #2]")
    });
    std::thread::sleep(std::time::Duration::from_millis(100));
    send_and_answer(&pty, &mock, b" what is it");
    assert_eq!(sent_parts(&mock), ["[Image #1][Image #2] what is it"]);
    let images = sent_images(&mock);
    assert_eq!(images.len(), 2, "{images:?}");
    assert_eq!(images[1], format!("data:image/png;base64,{PIXEL_PNG}"));
    let png = base64::engine::general_purpose::STANDARD
        .decode(images[0].strip_prefix("data:image/png;base64,").unwrap())
        .unwrap();
    assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"), "{png:?}");
    close(&pty, child);
    let _ = Command::new("kill")
        .args(["-TERM", &xvfb.id().to_string()])
        .status();
    let _ = xvfb.wait();
}

#[test]
fn context_footer_tracks_a_paused_stream_and_keeps_the_final_usage() {
    let mock = MockLlm::start(&json!({
        "max_model_len": 524288,
        "responses": [
            {"stream":[
                {"raw":"data: {\"usage\":{\"total_tokens\":131072}}\n\n"},
                {"delay":0.8},
                {"content":"live answer"},
                {"delay":0.8},
                {"usage":{"prompt_tokens":131072,"completion_tokens":32,"total_tokens":131104}}
            ]},
            {"message":"Footer test"}
        ]
    }))
    .unwrap();
    let dir = ScratchDir::new("ui-context").unwrap();
    let pty = Pty::open(ROWS, COLS).unwrap();
    let child = open_chat(&pty, &mock, dir.path());
    pty.send(b"x").unwrap();
    pty.send(b"\r").unwrap();
    pty.wait_for("reported usage while the stream is paused", |s| {
        s.contents().contains("ctx 25% 131K/524K")
    });
    pty.wait_for("new output after reported usage", |s| {
        s.contents().contains("ctx ~25% 131K/524K")
    });
    pty.wait_for("final usage after the background title", |s| {
        let screen = s.contents();
        screen.contains("Footer test") && screen.contains("ctx 25% 131K/524K")
    });
    close(&pty, child);
}

/// Alt+E (ESC e, as terminals send it) puts the model's rewrite in the
/// input box, and Enter sends that; the request for it is in no later one.
#[test]
fn alt_e_rewrites_the_draft_and_enter_sends_it() {
    let mock = MockLlm::start(&json!({
        "name": "alt-e",
        "max_model_len": 65536,
        "responses": [
            {"stream": [{"content": "Fix the typo in README.md"}]},
            {"stream": [{"content": "the answer"}]},
            {"message": "A title"},
        ],
    }))
    .unwrap();
    let dir = ScratchDir::new("ui-alt-e").unwrap();
    let pty = Pty::open(ROWS, COLS).unwrap();
    let child = open_chat(&pty, &mock, dir.path());
    pty.send(b"fix teh typo").unwrap();
    pty.wait_for("the draft", |s| s.contents().contains("› fix teh typo"));
    pty.send(b"\x1be").unwrap();
    pty.wait_for("the rewrite in the input box", |s| {
        s.contents().contains("› Fix the typo in README.md")
    });
    pty.send(b"\r").unwrap();
    pty.wait_for("the answer", |s| s.contents().contains("the answer"));
    let turn = &mock.chat_bodies()[1];
    let users: Vec<&Value> = turn["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["role"] == "user")
        .map(|m| &m["content"])
        .collect();
    assert_eq!(users, ["Fix the typo in README.md"]);
    close(&pty, child);
}

/// Alt+R shows a second look at the draft; Enter puts the better idea in
/// the input box and the next one sends it. The draft and the advice are in
/// no later request.
#[test]
fn alt_r_offers_a_better_idea_and_enter_sends_it() {
    let mock = MockLlm::start(&json!({
        "name": "alt-r",
        "max_model_len": 65536,
        "responses": [
            {"message": "<verdict>That hides the bug.</verdict><option><title>Fix the \
                parser</title><why>One line.</why><message>fix the parser in \
                main.rs</message></option>"},
            {"stream": [{"content": "the answer"}]},
            {"message": "A title"},
        ],
    }))
    .unwrap();
    let dir = ScratchDir::new("ui-alt-r").unwrap();
    let pty = Pty::open(ROWS, COLS).unwrap();
    let child = open_chat(&pty, &mock, dir.path());
    pty.send(b"skip the test").unwrap();
    pty.wait_for("the draft", |s| s.contents().contains("› skip the test"));
    pty.send(b"\x1br").unwrap();
    pty.wait_for("the second look", |s| {
        s.contents().contains("That hides the bug.") && s.contents().contains("› skip the test")
    });
    std::thread::sleep(Duration::from_millis(500));
    pty.send(b"\r").unwrap();
    pty.wait_for("the idea in the input box", |s| {
        !s.contents().contains("That hides the bug.")
            && s.contents().contains("› fix the parser in main.rs")
    });
    std::thread::sleep(Duration::from_millis(500));
    pty.send(b"\r").unwrap();
    pty.wait_for("the answer", |s| s.contents().contains("the answer"));
    let turn = mock.chat_bodies()[1]["messages"].to_string();
    assert!(turn.contains("fix the parser in main.rs"), "{turn}");
    assert!(!turn.contains("skip the test"), "{turn}");
    assert!(!turn.contains("hides the bug"), "{turn}");
    close(&pty, child);
}
