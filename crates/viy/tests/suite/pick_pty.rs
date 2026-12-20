//! `viy chat` opens where the user last picked (`route.json` in the state
//! folder), and a chat resumed goes where it went, under a
//! pseudo-terminal in a home of the test's own: a synthetic ChatGPT
//! profile, whose Codex never runs, as no turn is sent.

use std::process::Command;
use std::time::Duration;

use serde_json::json;
use viy_config::accounts::Account;
use viy_config::accounts::Accounts;
use viy_config::accounts::Backend;
use viy_testkit::pty::Pty;
use viy_testkit::pty::wait_exit;
use viy_testkit::scratch::ScratchDir;
use viy_testkit::screen::dump;

#[test]
fn viy_opens_where_the_user_last_picked_and_a_resumed_chat_where_it_went() {
    let scratch = ScratchDir::new("pick-pty").unwrap();
    let home = scratch.path().join("home");
    let project = scratch.path().join("project");
    std::fs::create_dir_all(project.join(".viy")).unwrap();
    let project = std::fs::canonicalize(&project).unwrap();
    let paths = viy_config::Paths::under(&home);
    let state = paths.state_dir();
    let mut accounts = Accounts::load(&state).unwrap();
    accounts
        .insert(Account {
            backend: Backend::Chatgpt,
            email: "me@x.com".into(),
            plan: None,
        })
        .unwrap();
    accounts.save().unwrap();
    std::fs::write(
        state.join("route.json"),
        "{\"backend\":\"chatgpt\",\"profile\":\"me@x.com\",\"model\":\"gpt-sol\",\
         \"effort\":\"high\"}\n",
    )
    .unwrap();
    // A chat left on the pod at low.
    let sessions = paths.sessions_dir();
    std::fs::create_dir_all(&sessions).unwrap();
    let id = "20261201-100000-aaa0";
    let ts = 1_762_000_000.0;
    std::fs::write(
        sessions.join(format!("{id}.jsonl")),
        format!(
            "{}\n{}\n{}\n{}\n",
            json!({"t": "meta", "id": id, "created": ts, "project": project, "model": "m"}),
            json!({"t": "route", "backend": "pod", "effort": "low"}),
            json!({"t": "msg", "message": {"role": "user", "content": "on the pod"}, "ts": ts + 1.0}),
            json!({"t": "msg", "message": {"role": "assistant", "content": "answer from the pod"}, "ts": ts + 2.0}),
        ),
    )
    .unwrap();
    let pty = Pty::open(30, 120).unwrap();
    let mut child = pty
        .spawn(
            Command::new(env!("CARGO_BIN_EXE_viy"))
                .arg("chat")
                .current_dir(&project)
                .env("HOME", &home)
                .env_remove("XDG_CONFIG_HOME")
                .env_remove("XDG_DATA_HOME")
                .env_remove("XDG_STATE_HOME")
                .env_remove("RUNPOD_API_KEY")
                .env_remove("VLLM_BASE_URL")
                .env_remove("DISPLAY")
                .env_remove("WAYLAND_DISPLAY")
                .env("CODEX_BIN", "/nonexistent/codex")
                .env("VLLM_API_KEY", "fake-key")
                .env("CHAT_AUTO_TITLE", "0")
                .env("TOOLS_ENABLED", "0"),
        )
        .unwrap();
    pty.wait_for("the new chat on the last pick", |s| {
        let text = s.contents();
        text.contains("ChatGPT gpt-sol")
            && text.contains("me@x.com")
            && text.contains("effort high")
    });
    pty.send(b"/resume").unwrap();
    std::thread::sleep(Duration::from_millis(400));
    pty.send(b"\r").unwrap();
    pty.wait_for("the pick", |s| s.contents().contains("on the pod"));
    std::thread::sleep(Duration::from_millis(400));
    pty.send(b"\r").unwrap();
    pty.wait_for("the pod chat on the pod at low", |s| {
        let text = s.contents();
        text.contains("answer from the pod") && text.contains("effort low")
    });
    pty.with_screen(|p| {
        let text = p.screen().contents();
        assert!(!text.contains("ChatGPT gpt-sol"), "{}", dump(p.screen()));
    });
    pty.send(b"\x04").unwrap();
    let status = wait_exit(&mut child).unwrap();
    assert!(status.success(), "{status}");
    // Resuming picked nothing.
    assert!(
        std::fs::read_to_string(state.join("route.json"))
            .unwrap()
            .contains("\"gpt-sol\"")
    );
}
