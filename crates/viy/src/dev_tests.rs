//! `viy dev drive` against the scripted model server: every recorded
//! scenario without build tools sends what rp sent for it (WP 3.2's gate,
//! with `tools/drive_rp.py --client viy` on fakellm as its twin).

use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;
use viy_testkit::mock_llm::MockLlm;
use viy_testkit::scenario;
use viy_testkit::scratch::ScratchDir;

use crate::Terminal;

/// The chat's notifications as desktop popups (kb d186, d199): which one
/// and when is the terminal UI's (viy-term's app tests); the popup is
/// `notify-send` at normal urgency with viy's own words.
#[test]
fn the_chats_notifications_are_normal_desktop_popups() {
    use viy_pod::notice::desktop_notify;
    use viy_term::notification::Notification;
    use viy_testkit::exec::{FakeExec, Reply};

    let exec = FakeExec::new([Reply::Exited(0), Reply::Exited(0)]);
    for notification in [
        Notification::ResponseReady,
        Notification::ActionRequired {
            what: "destructive command",
        },
    ] {
        desktop_notify(&exec, &super::alert(notification));
    }
    let sent: Vec<Vec<String>> = exec.sent().iter().map(viy_exec::Command::argv).collect();
    let popup = |body: &str| {
        ["notify-send", "-a", "viy", "-u", "normal", "viy", body]
            .map(String::from)
            .to_vec()
    };
    assert_eq!(
        sent,
        [
            popup("Response ready."),
            popup("Action required: destructive command.")
        ]
    );
}

/// Runs `viy dev ARGS` as `crate::run` does, but with `home` as its home
/// (`Paths::under`), as the other session-writing tests have their own: the
/// env's `target/test-home` is shared by every test and every `cargo test`
/// running at once, and two chats saved there in the same second could get
/// the same session id and write to one log.
fn run_capture(home: &std::path::Path, args: &[&str]) -> (i32, Vec<Value>, String) {
    let cli = crate::cli::parse(args.iter().map(std::ffi::OsString::from)).unwrap();
    let crate::cli::Command::Dev(dev) = &cli.command else {
        panic!("not a dev command: {args:?}")
    };
    assert!(!dev.live(), "a live run reads the real config");
    let paths = viy_config::Paths::under(home);
    let mut out = Vec::new();
    let (code, err) = match super::run(
        dev,
        &paths,
        super::scripted_base(),
        &mut out,
        Terminal::default(),
    ) {
        Ok(()) => (0, String::new()),
        Err(failure) => (
            failure.code,
            failure.message.map(|m| m + "\n").unwrap_or_default(),
        ),
    };
    let events = String::from_utf8(out)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    (code, events, err)
}

/// Drives scenario `name` through viy against the scripted server, from a
/// workspace laid out as the scenario says (as drive_rp does): its events,
/// its requests normalized as drive_rp writes them, and its session log
/// normalized as drive_rp normalizes rp's.
fn drive(name: &str) -> (Vec<Value>, Vec<Value>, Option<Vec<Value>>) {
    let file = scenario::dir().join(format!("{name}.json"));
    let script = scenario::load(name).unwrap();
    let mock = MockLlm::start(&script).unwrap();
    let scratch = ScratchDir::new("drive").unwrap();
    let base = std::fs::canonicalize(scratch.path()).unwrap();
    let workspace = base.join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    for (rel, text) in script["workspace"].as_object().into_iter().flatten() {
        let path = workspace.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text.as_str().unwrap()).unwrap();
    }
    let result = base.join("result.json");
    let (code, events, err) = run_capture(
        &base.join("home"),
        &[
            "dev",
            "drive",
            file.to_str().unwrap(),
            "--url",
            &mock.uri(),
            "--result",
            result.to_str().unwrap(),
            "--dir",
            workspace.to_str().unwrap(),
        ],
    );
    assert_eq!((code, err.as_str()), (0, ""), "{name}");
    let result: Value = serde_json::from_str(&std::fs::read_to_string(result).unwrap()).unwrap();
    let today = result["today"].as_str().unwrap();
    let subs = [
        (today, "{TODAY}"),
        (workspace.to_str().unwrap(), "{WORKSPACE}"),
        (base.to_str().unwrap(), "{BASE}"),
    ];
    let log = mock
        .requests()
        .iter()
        .map(|r| scenario::normalize(&r.log_entry(), &subs))
        .collect();
    let session = result["session"]
        .as_str()
        .map(|path| scenario::session_events(path.as_ref(), &subs).unwrap());
    (events, log, session)
}

fn tools_off(name: &str) -> bool {
    scenario::load(name).unwrap()["config"]["TOOLS_ENABLED"] == "0"
}

#[test]
fn every_scenario_without_build_tools_sends_what_rp_sent() {
    let names: Vec<String> = scenario::recorded()
        .unwrap()
        .into_iter()
        .filter(|n| tools_off(n))
        .collect();
    assert!(names.len() >= 4, "{names:?}");
    for name in names {
        let (_, viy, session) = drive(&name);
        let rp = scenario::rp_log(&name).unwrap().entries;
        assert_eq!(scenario::compare(&rp, &viy), None, "{name}");
        // And keeps the session rp kept: the same events, keys in order.
        let rp_session = scenario::rp_session(&name).unwrap().unwrap();
        assert_eq!(
            scenario::session_diff(&rp_session, &session.unwrap()),
            None,
            "{name}: the session log"
        );
    }
}

#[test]
fn drive_shows_scenario_one_as_events() {
    let (events, _, _) = drive("plain-two-turns");
    let mut types: Vec<&str> = events
        .iter()
        .map(|e| e["msg"]["type"].as_str().unwrap())
        .filter(|t| !t.ends_with("_delta"))
        .collect();
    // A streamed request may publish several context updates between deltas.
    types.dedup_by(|a, b| *a == "token_count" && *b == "token_count");
    assert_eq!(
        types,
        [
            // What the footer shows from the start.
            "effort_changed",
            "token_count",
            "turn_started",
            // The chat's name: its first message, then its title.
            "title_changed",
            "round_started",
            "token_count",
            "background",
            "turn_complete",
            "title_changed",
            "background",
            "turn_started",
            "round_started",
            "token_count",
            "turn_complete",
            "shutdown_complete"
        ]
    );
    let answer: String = events
        .iter()
        .filter(|e| e["id"] == "2" && e["msg"]["type"] == "agent_message_content_delta")
        .map(|e| e["msg"]["delta"].as_str().unwrap())
        .collect();
    assert_eq!(
        answer,
        "Rain on the tin roof\na thousand small drums at once\nthen the gutter sighs"
    );
    let titles: Vec<&Value> = events
        .iter()
        .filter(|e| e["msg"]["type"] == "title_changed")
        .map(|e| &e["msg"]["title"])
        .collect();
    assert_eq!(
        titles,
        ["What is a haiku? One sentence, please.", "Haiku definition"]
    );
}

#[test]
fn the_chat_takes_the_key_and_model_from_the_backend() {
    let scratch = ScratchDir::new("drive").unwrap();
    let file = scratch.path().join("hosted.json");
    let script = json!({
        "name": "hosted",
        "config": {"TOOLS_ENABLED": "0", "BACKEND": "openai", "ENDPOINT_API_KEY": "ek",
                   "ENDPOINT_MODEL": "m1", "CHAT_AUTO_TITLE": "0"},
        "steps": [{"user": "hi"}],
        "responses": [{"stream": [{"content": "hello"}]}],
    });
    std::fs::write(&file, script.to_string()).unwrap();
    let mock = MockLlm::start(&script).unwrap();
    let home = ScratchDir::new("dev-home").unwrap();
    let (code, _, err) = run_capture(
        home.path(),
        &[
            "dev",
            "drive",
            file.to_str().unwrap(),
            "--url",
            &mock.uri(),
            "--dir",
            scratch.path().to_str().unwrap(),
        ],
    );
    assert_eq!((code, err.as_str()), (0, ""));
    let post = &mock.requests()[1];
    assert_eq!(post.header("authorization"), Some("Bearer ek"));
    assert_eq!(post.body.as_ref().unwrap()["model"], "m1");
}

#[test]
fn drive_says_what_is_wrong_with_a_missing_scenario() {
    let home = ScratchDir::new("dev-home").unwrap();
    let (code, _, err) = run_capture(
        home.path(),
        &[
            "dev",
            "drive",
            "/nonexistent/scenario.json",
            "--url",
            "http://127.0.0.1:9",
        ],
    );
    assert_eq!(code, 1);
    assert!(err.starts_with("/nonexistent/scenario.json: "), "{err}");
}

#[test]
fn dev_is_hidden_from_help() {
    let mut out = Vec::new();
    let mut err = Vec::new();
    crate::run(
        ["--help"].map(std::ffi::OsString::from),
        &mut out,
        &mut err,
        Terminal::default(),
    );
    assert!(!String::from_utf8(out).unwrap().contains("dev"));
}

#[test]
fn live_runs_take_the_given_config_under_the_scenario() {
    let mut base = viy_config::Config::defaults();
    base.set("VLLM_API_KEY", "real");
    base.set("TOOLS_ENABLED", "1");
    let cfg = super::config(base, &json!({"config": {"TOOLS_ENABLED": "0"}})).unwrap();
    assert_eq!(
        (cfg.get("VLLM_API_KEY"), cfg.get("TOOLS_ENABLED")),
        (Some("real"), Some("0"))
    );
    assert_eq!(super::scripted_base().get("VLLM_API_KEY"), Some("fake-key"));
    let cli = crate::cli::parse(
        ["dev", "drive", "s.json", "--url", "u", "--live"].map(std::ffi::OsString::from),
    )
    .unwrap();
    let crate::cli::Command::Dev(args) = cli.command else {
        panic!()
    };
    assert!(args.live());
}

#[test]
fn a_scripted_run_refuses_instruction_files_from_outside_the_workspace() {
    let scratch = ScratchDir::new("drive").unwrap();
    let outer = std::fs::canonicalize(scratch.path()).unwrap();
    std::fs::write(outer.join("AGENTS.md"), "the folder's own rules").unwrap();
    let inner = outer.join("ws");
    std::fs::create_dir(&inner).unwrap();
    let file = scenario::dir().join("plain-two-turns.json");
    let home = ScratchDir::new("dev-home").unwrap();
    let (code, events, err) = run_capture(
        home.path(),
        &[
            "dev",
            "drive",
            file.to_str().unwrap(),
            "--url",
            "http://127.0.0.1:9",
            "--dir",
            inner.to_str().unwrap(),
        ],
    );
    assert_eq!(code, 1);
    assert!(events.is_empty());
    assert!(
        err.starts_with(&format!(
            "an instruction file from outside the scenario would be sent: {}",
            outer.join("AGENTS.md").display()
        )),
        "{err}"
    );
}

#[test]
fn a_scripted_run_in_a_project_refuses_the_projects_own_files() {
    // A project whose own instruction file a scenario must never carry,
    // built here so the test does not rely on one above the repository.
    let scratch = ScratchDir::new("drive").unwrap();
    std::fs::write(
        scratch.path().join("AGENTS.md"),
        "The project's own rules.\n",
    )
    .unwrap();
    let dir = scratch.path().join("src");
    std::fs::create_dir(&dir).unwrap();
    let file = scenario::dir().join("plain-two-turns.json");
    let home = ScratchDir::new("dev-home").unwrap();
    let (code, _, err) = run_capture(
        home.path(),
        &[
            "dev",
            "drive",
            file.to_str().unwrap(),
            "--url",
            "http://127.0.0.1:9",
            "--dir",
            dir.to_str().unwrap(),
        ],
    );
    assert_eq!(code, 1, "{err}");
    assert!(
        err.starts_with("an instruction file from outside the scenario would be sent: "),
        "{err}"
    );
}

/// `viy dev chat`'s plain renderer: each line is answered in turn, the
/// answers stream as text, and the chat closes once the last is answered.
#[test]
fn dev_chat_in_plain_answers_each_line_then_closes() {
    let script = scenario::load("plain-two-turns").unwrap();
    let mock = MockLlm::start(&script).unwrap();
    let scratch = ScratchDir::new("dev-chat").unwrap();
    let workspace = std::fs::canonicalize(scratch.path()).unwrap();
    let mut cfg = super::scripted_base();
    for (key, value) in script["config"].as_object().unwrap() {
        cfg.set(key, value.as_str().unwrap());
    }
    let home = ScratchDir::new("dev-home").unwrap();
    let paths = viy_config::Paths::under(home.path());
    let http: std::sync::Arc<dyn viy_http::HttpClient> =
        std::sync::Arc::new(viy_http::ReqwestHttp::new().unwrap());
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let mut out = Vec::new();
    runtime.block_on(async {
        let mut chat = super::chat(&cfg, &mock.uri(), http, &paths, &workspace, true).unwrap();
        chat.discover_max_model_len().await;
        let mut engine =
            viy_agent::Engine::spawn(std::sync::Arc::new(viy_agent::chat::ChatTurns::new(chat)));
        let (lines, rx) = tokio::sync::mpsc::unbounded_channel();
        let steps: Vec<String> = script["steps"]
            .as_array()
            .unwrap()
            .iter()
            .map(|step| step["user"].as_str().unwrap().to_string())
            .collect();
        // Each line after the one before has been answered and named, as
        // drive_rp waits for rp's title thread: the script holds the
        // requests in rp's order, and the title request, started in the
        // background, would otherwise race the next turn's.
        let feed = async {
            for (i, line) in steps.into_iter().enumerate() {
                let titles = || {
                    mock.requests()
                        .iter()
                        .filter(|r| r.body.as_ref().is_some_and(|b| b["stream"] == false))
                        .count()
                };
                let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
                while titles() < i && tokio::time::Instant::now() < deadline {
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                }
                lines.send(line).unwrap();
            }
            drop(lines);
        };
        let (chat, ()) = tokio::join!(
            super::plain_chat(&mut engine, Vec::new(), rx, &mut out),
            feed
        );
        chat.unwrap();
    });
    assert_eq!(
        String::from_utf8(out).unwrap(),
        "A haiku is a short Japanese poem of three lines with five, seven and five syllables.\n\
         Rain on the tin roof\na thousand small drums at once\nthen the gutter sighs\n"
    );
    // Both turns and the title were asked, in rp's order.
    assert_eq!(mock.requests().len(), 4);
}

/// rp's `TabTitleTests.test_off_in_config`: on by default, off for `0`,
/// and on only for `1`, as rp reads it.
#[test]
fn the_tab_title_follows_the_config() {
    let mut cfg = viy_config::Config::defaults();
    assert!(super::tab_title(&cfg));
    cfg.set("CHAT_TAB_TITLE", "0");
    assert!(!super::tab_title(&cfg));
    cfg.set("CHAT_TAB_TITLE", "yes");
    assert!(!super::tab_title(&cfg));
    cfg.set("CHAT_TAB_TITLE", "1");
    assert!(super::tab_title(&cfg));
}

/// CHAT_HEADER, viy's own key: the header unless it is set to anything
/// but `1` (NO_COLOR, from the environment, is not set in tests).
#[test]
fn chat_header_follows_its_key() {
    let mut cfg = viy_config::Config::defaults();
    if std::env::var_os("NO_COLOR").is_none() {
        assert!(crate::dev::chat_header(&cfg).is_some());
    }
    cfg.set("CHAT_HEADER", "0");
    assert!(crate::dev::chat_header(&cfg).is_none());
}

/// The directory under the header's title, as Codex writes it.
#[test]
fn the_headers_directory_is_written_from_home() {
    use std::path::Path;
    let home = Some(Path::new("/home/me"));
    assert_eq!(crate::dev::home_relative(Path::new("/home/me"), home), "~");
    assert_eq!(
        crate::dev::home_relative(Path::new("/home/me/Projects/x"), home),
        "~/Projects/x"
    );
    assert_eq!(
        crate::dev::home_relative(Path::new("/home/meadow"), home),
        "/home/meadow"
    );
    assert_eq!(crate::dev::home_relative(Path::new("/srv"), None), "/srv");
}

/// rpctl test_modes CarouselTests.test_start_mode_comes_from_config.
#[test]
fn start_mode_comes_from_config() {
    let mut cfg = viy_config::Config::defaults();
    assert_eq!(super::chat_mode(&cfg).name, "normal");
    cfg.set("CHAT_MODE", "Auto ");
    assert_eq!(super::chat_mode(&cfg).name, "auto");
    cfg.set("CHAT_MODE", "yolo");
    assert_eq!(super::chat_mode(&cfg).name, "yolo");
    // rpctl's name is no mode now (kb d200): normal, never more yes.
    cfg.set("CHAT_MODE", "auto-yes");
    assert_eq!(super::chat_mode(&cfg).name, "normal");
    cfg.set("CHAT_MODE", "bogus");
    assert_eq!(super::chat_mode(&cfg).name, "normal");
}

/// `--rounds`: every main-chat reply on its own line, as rpctl's bench
/// harnesses logged them; the capped round's tools held back and its
/// notice the end of the message that carried it (WP 8.7).
#[test]
fn drive_logs_each_round_for_the_benches() {
    let name = "tool-cap-notice";
    let file = scenario::dir().join(format!("{name}.json"));
    let script = scenario::load(name).unwrap();
    let mock = MockLlm::start(&script).unwrap();
    let scratch = ScratchDir::new("drive-rounds").unwrap();
    let base = std::fs::canonicalize(scratch.path()).unwrap();
    let workspace = base.join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    for (rel, text) in script["workspace"].as_object().into_iter().flatten() {
        std::fs::write(workspace.join(rel), text.as_str().unwrap()).unwrap();
    }
    let rounds = base.join("rounds.jsonl");
    let (code, _, err) = run_capture(
        &base.join("home"),
        &[
            "dev",
            "drive",
            file.to_str().unwrap(),
            "--url",
            &mock.uri(),
            "--dir",
            workspace.to_str().unwrap(),
            "--rounds",
            rounds.to_str().unwrap(),
        ],
    );
    assert_eq!((code, err.as_str()), (0, ""));
    let recs: Vec<Value> = std::fs::read_to_string(rounds)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let modes: Vec<&str> = recs.iter().map(|r| r["tools"].as_str().unwrap()).collect();
    assert_eq!(modes, ["auto", "auto", "none"], "{recs:?}");
    assert!(recs.iter().all(|r| r["turn"] == 0));
    assert_eq!(recs[0]["notice"], Value::Null);
    assert!(
        recs[2]["notice"]
            .as_str()
            .unwrap()
            .ends_with("could not verify.]"),
        "{}",
        recs[2]["notice"]
    );
    assert_eq!(recs[0]["tool_calls"][0]["function"]["name"], "list_dir");
    assert!(recs[2]["usage"].is_object() || recs[2]["usage"].is_null());
}
