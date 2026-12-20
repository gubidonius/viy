//! `/backend`, `/profile`, `/model` and `/effort` (kb d204, d205, d206,
//! d208). The ChatGPT
//! catalog is the one a profile's Codex home keeps, so no Codex runs, and
//! no Claude Code either: a turn on a subscription here meets a CODEX_BIN
//! or CLAUDE_BIN that is not there, which shows where it went. The
//! app-server and Claude Code are viy-codex's and viy-claude's to test.

use std::sync::atomic::AtomicUsize;

use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;
use viy_protocol::Event;
use viy_testkit::scratch::ScratchDir;

use super::super::tests::Direct;
use super::super::tests::direct;
use super::*;
use crate::engine::BoxFuture;
use crate::engine::Turns;
use crate::server::Ready;
use crate::server::Server;
use crate::sessions::Sessions;

/// Two models as Codex's cache has them: the first listed is the default.
fn catalog() -> Value {
    let levels = |efforts: &[&str]| -> Value {
        efforts
            .iter()
            .map(|e| json!({"effort": e, "description": e}))
            .collect()
    };
    json!({"models": [
        {"slug": "gpt-mini", "display_name": "Mini", "description": "fast",
         "priority": 2, "visibility": "list", "context_window": 100_000,
         "supported_reasoning_levels": levels(&["low", "medium"]),
         "default_reasoning_level": "low"},
        {"slug": "gpt-sol", "display_name": "Sol", "description": "deep",
         "priority": 1, "visibility": "list", "context_window": 400_000,
         "effective_context_window_percent": 95,
         "supported_reasoning_levels": levels(&["low", "medium", "high", "xhigh"]),
         "default_reasoning_level": "medium"},
    ]})
}

fn account(email: &str) -> Account {
    Account {
        backend: Backend::Chatgpt,
        email: email.into(),
        plan: Some("plus".into()),
    }
}

/// Adds a ChatGPT profile whose home holds `catalog`.
fn add_profile(state: &std::path::Path, email: &str, catalog: &Value) {
    let mut accounts = Accounts::load(state).unwrap();
    accounts.insert(account(email)).unwrap();
    accounts.save().unwrap();
    let home = accounts.home(&account(email));
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(home.join("catalog.json"), catalog.to_string()).unwrap();
}

/// Adds a Claude profile.
fn add_claude(state: &std::path::Path, email: &str) {
    let mut accounts = Accounts::load(state).unwrap();
    accounts
        .insert(Account {
            backend: Backend::Claude,
            email: email.into(),
            plan: Some("max".into()),
        })
        .unwrap();
    accounts.save().unwrap();
}

/// A chat with one ChatGPT profile, me@x.com, whose Codex home holds a
/// fresh catalog, and whose CODEX_BIN and CLAUDE_BIN are not there.
fn rig() -> (Direct, ScratchDir) {
    let state = ScratchDir::new("route").unwrap();
    let d = chat_in(state.path());
    add_profile(state.path(), "me@x.com", &catalog());
    (d, state)
}

/// A chat whose state folder is `state`, whose CODEX_BIN and CLAUDE_BIN
/// are not there.
fn chat_in(state: &std::path::Path) -> Direct {
    let mut d = direct(
        json!([{"stream": [{"content": "from the pod"}]}]),
        &[
            ("CODEX_BIN", "/nonexistent/codex"),
            ("CLAUDE_BIN", "/nonexistent/claude"),
        ],
    );
    d.chat.places.state_dir = state.to_path_buf();
    d.chat.places.claude_run = Some(state.join("claude-run"));
    d
}

/// viy opened again on the machine whose state folder is `state`: a new
/// chat, as `viy` opens one.
fn reopened(state: &std::path::Path) -> Direct {
    let mut d = chat_in(state);
    d.chat.open_where_last_picked();
    d.chat.opened(&d.ctx);
    d
}

/// What `route.json` keeps: the last route picked.
fn last_pick(state: &std::path::Path) -> String {
    std::fs::read_to_string(state.join(PICK_FILE)).unwrap()
}

fn pod(effort: &str) -> Route {
    Route {
        backend: "pod".into(),
        profile: None,
        model: None,
        effort: Some(effort.into()),
    }
}

fn claude(email: &str, model: &str, effort: &str) -> Route {
    Route {
        backend: "claude".into(),
        profile: Some(email.into()),
        model: Some(model.into()),
        effort: Some(effort.into()),
    }
}

/// Every event since the last call.
fn events(d: &mut Direct) -> Vec<EventMsg> {
    std::iter::from_fn(|| d.rx.try_recv().ok())
        .map(|e: Event| e.msg)
        .collect()
}

fn said(events: &[EventMsg]) -> Vec<String> {
    events
        .iter()
        .filter_map(|e| match e {
            EventMsg::Notice(n) if n.code != "context_length" => Some(n.message.clone()),
            _ => None,
        })
        .collect()
}

fn efforts(events: &[EventMsg]) -> Vec<EffortChangedEvent> {
    events
        .iter()
        .filter_map(|e| match e {
            EventMsg::EffortChanged(e) => Some(e.clone()),
            _ => None,
        })
        .collect()
}

/// `line` with its question answered `answer`; the question's options and
/// the events.
async fn answering(d: &mut Direct, line: &str, answer: Answer) -> (Vec<String>, Vec<EventMsg>) {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let mut old = std::mem::replace(&mut d.rx, rx);
    let ctx = d.ctx.clone();
    let waiting = tokio::spawn(async move {
        let mut seen = Vec::new();
        loop {
            let event = old.recv().await.unwrap();
            if let EventMsg::QuestionRequest(q) = &event.msg {
                ctx.answer(&q.question_id, answer);
                return (q.question.options.clone(), seen, old);
            }
            seen.push(event.msg);
        }
    });
    d.chat.command(&d.ctx, line).await;
    let (options, mut seen, old) = waiting.await.unwrap();
    drop(tx);
    d.rx = old;
    seen.extend(events(d));
    (options, seen)
}

fn replayed(d: &Direct, store: &Sessions) -> crate::sessions::State {
    let id = d.chat.session_id().unwrap();
    crate::sessions::replay(&store.path_of(&id)).unwrap()
}

fn chatgpt(model: &str, effort: &str) -> Route {
    Route {
        backend: "chatgpt".into(),
        profile: Some("me@x.com".into()),
        model: Some(model.into()),
        effort: Some(effort.into()),
    }
}

#[tokio::test]
async fn backend_chatgpt_sends_the_turns_to_chatgpt_not_the_pod() {
    let (mut d, _state) = rig();
    d.chat.command(&d.ctx, "/backend chatgpt").await;
    let seen = events(&mut d);
    assert_eq!(
        said(&seen),
        ["backend chatgpt me@x.com: Sol (gpt-sol), effort medium \
          (/profile, /model, /effort; /backend picks another)"]
    );
    assert_eq!(
        efforts(&seen),
        [EffortChangedEvent {
            effort: "medium".into(),
            backend: Some("chatgpt".into()),
            profile: Some("me@x.com".into()),
            model: Some("gpt-sol".into()),
        }]
    );
    assert!(d.chat.on_subscription());
    // Codex keeps 95% of the window.
    assert_eq!(d.chat.max_model_len(), 380_000);
    d.send("hi").await;
    let shown = said(&events(&mut d));
    assert!(
        shown.iter().any(|s| s
            .starts_with("connection failed: could not start /nonexistent/codex (")
            && s.ends_with("); install Codex or set CODEX_BIN")),
        "{shown:?}"
    );
    // Not the pod's hint, and nothing reached the pod.
    assert!(!shown.iter().any(|s| s.contains("viy status")), "{shown:?}");
    assert!(d.mock.chat_bodies().is_empty());
}

#[tokio::test]
async fn backend_runpod_goes_back_to_the_pod() {
    let (mut d, _state) = rig();
    d.chat.settings.reasoning_effort = "xhigh".into();
    d.chat.command(&d.ctx, "/backend chatgpt").await;
    d.chat.command(&d.ctx, "/effort low").await;
    events(&mut d);
    d.chat.command(&d.ctx, "/backend runpod").await;
    let seen = events(&mut d);
    assert_eq!(said(&seen), ["backend runpod (pod): m, effort xhigh"]);
    assert_eq!(efforts(&seen)[0].model, None);
    assert_eq!(efforts(&seen)[0].backend, None);
    assert!(!d.chat.on_subscription());
    d.send("hi").await;
    let sent = d.mock.chat_bodies();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["model"], "m");
    assert!(sent[0].get("reasoning_effort").is_none());
    assert_eq!(sent[0]["chat_template_kwargs"]["reasoning_effort"], "xhigh");
}

/// Every backend is offered, the pods marked, and every one can be
/// picked: one with no profile yet takes the chat with none (kb d208).
#[tokio::test]
async fn backend_alone_offers_every_backend() {
    let (mut d, _state) = rig();
    let (options, seen) = answering(&mut d, "/backend", Answer::Pick(2)).await;
    assert_eq!(
        options,
        [
            "runpod        pod: m",
            "nebius        pod: m",
            "chatgpt       me@x.com (plus)",
            "claude        no profile yet (/profile add <email> once on it)",
            "abliteration  no profile yet (/profile add <email> once on it)",
        ]
    );
    assert!(d.chat.on_subscription());
    assert!(said(&seen)[0].starts_with("backend chatgpt me@x.com: Sol"));
    // Cancelled: nothing changes.
    answering(&mut d, "/backend", Answer::No).await;
    assert!(d.chat.on_subscription());
    // A backend without a profile: the chat is on it, with none.
    let (_, seen) = answering(&mut d, "/backend", Answer::Pick(4)).await;
    assert_eq!(
        said(&seen),
        [
            "backend abliteration: no profile yet: /profile add <email> adds one with its API \
             key (nothing is sent until it has one)"
        ]
    );
    assert_eq!(
        efforts(&seen)
            .last()
            .map(|e| (e.backend.clone(), e.profile.clone())),
        Some((Some("abliteration".into()), None))
    );
    assert_eq!(
        d.chat.route(),
        Route {
            backend: "abliteration".into(),
            profile: None,
            model: None,
            effort: None,
        }
    );
    let (options, _) = answering(&mut d, "/backend", Answer::No).await;
    assert_eq!(options.len(), 5);
}

/// A turn on a backend with no profile is not sent: the line comes back
/// with a warning. So is one whose profile was removed meanwhile.
#[tokio::test]
async fn no_turn_goes_without_a_profile() {
    let (mut d, state) = rig();
    d.chat.command(&d.ctx, "/backend claude").await;
    events(&mut d);
    assert_eq!(
        d.chat.missing_profile().as_deref(),
        Some(
            "not sent: no Claude profile on this chat: /profile add <email> adds one, /profile \
             picks one (/backend picks another backend)"
        )
    );
    d.chat.command(&d.ctx, "/model").await;
    d.chat.command(&d.ctx, "/effort high").await;
    d.chat.command(&d.ctx, "/profile").await;
    d.chat.command(&d.ctx, "/compact").await;
    assert_eq!(
        said(&events(&mut d)),
        [
            "no Claude profile on this chat yet: /profile add <email> adds one",
            "no Claude profile on this chat yet: /profile add <email> adds one",
            "no Claude profile yet: /profile add <email> signs one in",
            "/compact: no Claude profile on this chat: /profile add <email> adds one, /profile \
             picks one (/backend picks another backend)",
        ]
    );
    // A profile added elsewhere: /profile picks it, and turns go.
    add_claude(state.path(), "me@c.com");
    d.chat.command(&d.ctx, "/profile me@c.com").await;
    assert_eq!(d.chat.missing_profile(), None);
    assert_eq!(d.chat.route().profile.as_deref(), Some("me@c.com"));
    // Removed while the chat is on it.
    let mut accounts = Accounts::load(state.path()).unwrap();
    accounts.remove(Backend::Claude, "me@c.com");
    accounts.save().unwrap();
    assert_eq!(
        d.chat.missing_profile().as_deref(),
        Some(
            "not sent: claude me@c.com is no longer a profile (viy profile lists them): /profile \
             picks another, /profile add <email> adds one"
        )
    );
    // The engine gives the line back with the warning.
    let ctx = d.ctx.clone();
    let turns = Arc::new(super::super::ChatTurns::new(d.chat));
    assert_eq!(
        Arc::clone(&turns).admit(ctx).await,
        Err(
            "not sent: claude me@c.com is no longer a profile (viy profile lists them): /profile \
             picks another, /profile add <email> adds one"
                .into()
        )
    );
}

/// `/backend nebius` with the machine on RunPod puts the chat on the pod
/// and starts `/provider nebius`, the rental's own switch.
#[tokio::test]
async fn backend_nebius_switches_the_rental_through_provider() {
    let (mut d, _state) = rig();
    d.chat.command(&d.ctx, "/backend chatgpt").await;
    events(&mut d);
    let ctx = d.ctx.clone();
    let pod = Arc::new(Commands::default());
    let turns = Arc::new(super::super::ChatTurns::with_server(
        d.chat,
        Arc::clone(&pod) as Arc<dyn Server>,
    ));
    Arc::clone(&turns)
        .command(ctx.clone(), "/backend nebius".into())
        .await;
    assert_eq!(
        *pod.run.lock().unwrap(),
        [("provider".to_string(), "nebius".to_string())]
    );
    assert_eq!(turns.with_chat(|c| c.on_subscription()), Some(false));
    let seen: Vec<EventMsg> = std::iter::from_fn(|| d.rx.try_recv().ok())
        .map(|e: Event| e.msg)
        .collect();
    assert_eq!(
        said(&seen),
        [
            "backend nebius (pod): m, effort medium",
            "the pod commands go from runpod to nebius: /provider nebius",
        ]
    );
    // The rental the machine is on: no switch.
    Arc::clone(&turns)
        .command(ctx, "/backend runpod".into())
        .await;
    assert_eq!(pod.run.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn model_picks_and_the_effort_follows_what_it_takes() {
    let (mut d, _state) = rig();
    d.chat.command(&d.ctx, "/model").await;
    assert_eq!(
        said(&events(&mut d)),
        ["model m: the pod's (/backend picks a subscription, and /model its model)"]
    );
    d.chat.command(&d.ctx, "/backend chatgpt").await;
    d.chat.command(&d.ctx, "/effort xhigh").await;
    events(&mut d);
    // Mini has no xhigh: its default.
    d.chat.command(&d.ctx, "/model gpt-mini").await;
    assert_eq!(said(&events(&mut d)), ["model Mini (gpt-mini), effort low"]);
    assert_eq!(d.chat.max_model_len(), 100_000);
    let (options, _) = answering(&mut d, "/model", Answer::Pick(0)).await;
    assert_eq!(options, ["Sol (gpt-sol): deep", "Mini (gpt-mini): fast"]);
    assert_eq!(d.chat.model(), "gpt-sol");
    d.chat.command(&d.ctx, "/model gpt-9").await;
    assert_eq!(
        said(&events(&mut d)),
        ["ChatGPT offers no gpt-9: gpt-sol, gpt-mini"]
    );
}

#[tokio::test]
async fn effort_takes_the_models_levels_on_subscription_and_rps_on_the_pod() {
    let (mut d, _state) = rig();
    d.chat.command(&d.ctx, "/effort high").await;
    assert_eq!(said(&events(&mut d)), ["usage: /effort xhigh|medium|low"]);
    d.chat.command(&d.ctx, "/backend chatgpt").await;
    events(&mut d);
    d.chat.command(&d.ctx, "/effort high").await;
    let seen = events(&mut d);
    assert_eq!(said(&seen), ["reasoning effort = high"]);
    assert_eq!(efforts(&seen)[0].effort, "high");
    d.chat.command(&d.ctx, "/effort minimal").await;
    assert_eq!(
        said(&events(&mut d)),
        ["usage: /effort low|medium|high|xhigh"]
    );
    let (options, _) = answering(&mut d, "/effort", Answer::Pick(3)).await;
    assert_eq!(options, ["low", "medium", "high", "xhigh"]);
    assert_eq!(d.chat.route(), chatgpt("gpt-sol", "xhigh"));
}

#[tokio::test]
async fn the_log_keeps_the_route_for_resume_and_new() {
    let (mut d, _state) = rig();
    let store = d.chat.sessions.clone().unwrap();
    d.chat.command(&d.ctx, "/backend chatgpt").await;
    d.chat.command(&d.ctx, "/effort high").await;
    d.send("hi").await;
    let first = d.chat.session_id().unwrap();
    assert_eq!(replayed(&d, &store).route, Some(chatgpt("gpt-sol", "high")));
    // A new chat starts where the user last picked: here.
    d.chat.command(&d.ctx, "/new").await;
    d.send("again").await;
    assert_ne!(d.chat.session_id().unwrap(), first);
    assert_eq!(replayed(&d, &store).route, Some(chatgpt("gpt-sol", "high")));
    // Back on the pod, then resuming the first chat goes to ChatGPT.
    d.chat.command(&d.ctx, "/backend runpod").await;
    events(&mut d);
    assert!(d.chat.attach_session(&d.ctx, &first).await);
    assert_eq!(d.chat.route(), chatgpt("gpt-sol", "high"));
    let seen = events(&mut d);
    assert_eq!(
        efforts(&seen),
        [EffortChangedEvent {
            effort: "high".into(),
            backend: Some("chatgpt".into()),
            profile: Some("me@x.com".into()),
            model: Some("gpt-sol".into()),
        }]
    );
    // The footer's gauge: that chat's history against the window the
    // profile's catalog gives Sol (kb d208).
    let gauges: Vec<_> = seen
        .iter()
        .filter_map(|e| match e {
            EventMsg::TokenCount(c) => Some(c.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(gauges.len(), 1, "{gauges:?}");
    assert_eq!(gauges[0].budget, 380_000);
    assert!(gauges[0].used > 0);
}

#[test]
fn a_chat_that_never_chose_is_on_the_pod() {
    let (mut d, _state) = rig();
    d.chat
        .use_account(&account("me@x.com"), "gpt-sol", "high", None)
        .unwrap();
    d.chat.follow_route(None);
    assert!(!d.chat.on_subscription());
    assert_eq!(d.chat.model(), "m");
    d.chat.follow_route(Some(&chatgpt("gpt-mini", "low")));
    assert_eq!(d.chat.route(), chatgpt("gpt-mini", "low"));
    // A route without a profile or model: the backend picked before it
    // had a profile, kept so (kb d208).
    let bare = Route {
        backend: "chatgpt".into(),
        profile: None,
        model: None,
        effort: None,
    };
    d.chat.follow_route(Some(&bare));
    assert!(d.chat.on_subscription());
    assert_eq!(d.chat.route(), bare);
    assert!(d.chat.missing_profile().is_some());
    // A route from before profiles goes to ChatGPT's default profile, and
    // so does one from before profiles were their emails (kb d207).
    for old in [None, Some("chatgpt".to_string())] {
        d.chat.follow_route(None);
        d.chat.follow_route(Some(&Route {
            profile: old,
            ..chatgpt("gpt-sol", "high")
        }));
        assert_eq!(d.chat.route(), chatgpt("gpt-sol", "high"));
    }
}

/// Two ChatGPT accounts: `/backend chatgpt` takes the default, `/profile`
/// picks between them, each with its own Codex home and catalog; `/backend`
/// takes a backend only (kb d208).
#[tokio::test]
async fn profile_switches_between_the_accounts_on_the_backend() {
    let (mut d, state) = rig();
    let mut other = catalog();
    other["models"][1]["slug"] = json!("gpt-work");
    add_profile(state.path(), "work@y.com", &other);
    // On the pod there is no profile to pick.
    d.chat.command(&d.ctx, "/profile work@y.com").await;
    assert_eq!(
        said(&events(&mut d)),
        [
            "/profile picks a profile's account: /backend chatgpt, claude or abliteration first \
             (a pod has none)"
        ]
    );
    d.chat.command(&d.ctx, "/backend chatgpt").await;
    assert_eq!(d.chat.route(), chatgpt("gpt-sol", "medium"));
    events(&mut d);
    d.chat.command(&d.ctx, "/profile Work@y.com").await;
    let seen = events(&mut d);
    assert_eq!(
        said(&seen),
        ["profile chatgpt work@y.com: Sol (gpt-work), effort medium"]
    );
    assert_eq!(efforts(&seen)[0].profile.as_deref(), Some("work@y.com"));
    assert_eq!(efforts(&seen)[0].model.as_deref(), Some("gpt-work"));
    assert_eq!(d.chat.route().profile.as_deref(), Some("work@y.com"));
    // `/backend chatgpt` on ChatGPT stays on the account the chat is on.
    d.chat.command(&d.ctx, "/backend chatgpt").await;
    assert_eq!(d.chat.route().profile.as_deref(), Some("work@y.com"));
    let (options, _) = answering(&mut d, "/backend", Answer::Pick(2)).await;
    assert_eq!(
        options,
        [
            "runpod        pod: m",
            "nebius        pod: m",
            "chatgpt       work@y.com (plus), 1 more (/profile)",
            "claude        no profile yet (/profile add <email> once on it)",
            "abliteration  no profile yet (/profile add <email> once on it)",
        ]
    );
    let (options, _) = answering(&mut d, "/profile", Answer::Pick(0)).await;
    assert_eq!(options, ["me@x.com (plus)", "work@y.com (plus)"]);
    assert_eq!(d.chat.route(), chatgpt("gpt-sol", "medium"));
    // The model stays when the other account offers it.
    d.chat.command(&d.ctx, "/model gpt-mini").await;
    d.chat.command(&d.ctx, "/profile work@y.com").await;
    assert_eq!(d.chat.model(), "gpt-mini");
    // Off ChatGPT and back: its default.
    d.chat.command(&d.ctx, "/backend runpod").await;
    d.chat.command(&d.ctx, "/backend chatgpt").await;
    assert_eq!(d.chat.route().profile.as_deref(), Some("me@x.com"));
    events(&mut d);
    d.chat.command(&d.ctx, "/profile nobody@z.com").await;
    d.chat.command(&d.ctx, "/backend work@y.com").await;
    d.chat.command(&d.ctx, "/backend chatgpt work@y.com").await;
    assert_eq!(
        said(&events(&mut d)),
        [
            "no ChatGPT profile nobody@z.com: /profile add nobody@z.com signs it in",
            "work@y.com: a backend is runpod, nebius, chatgpt, claude or abliteration (/profile <email> \
             picks the account)",
            "chatgpt work@y.com: a backend is runpod, nebius, chatgpt, claude or abliteration (/profile \
             <email> picks the account)",
        ]
    );
    assert_eq!(d.chat.route().profile.as_deref(), Some("me@x.com"));
}

/// A viy that stands in for `viy profile add`: says what it was asked, as
/// the real one does, on both streams, and with `ok` puts `after` (the
/// registry with the account added) in place and succeeds.
fn fake_viy(dir: &std::path::Path, state: &std::path::Path, ok: bool) -> std::path::PathBuf {
    let script = dir.join(if ok { "viy-ok" } else { "viy-fails" });
    let end = if ok {
        format!(
            "cp '{}' '{}'\nprintf 'Paste code here if prompted > '\necho 'chatgpt new@z.com: signed in'\n",
            dir.join("after.json").display(),
            state.join("accounts.json").display()
        )
    } else {
        "echo 'the sign-in did not finish: nothing was added' >&2\nexit 1\n".to_string()
    };
    write_script(
        &script,
        &format!("echo \"asked: $*\"\nprintf '\\033[1mOpening browser\\033[0m\\r\\n'\n{end}"),
    );
    script
}

/// Writes a shell script with `body` and waits until it can be run: a
/// sibling test that forks while it is open for writing makes exec fail
/// with ETXTBSY for a moment (as web_tests.rs waits). The probe runs with
/// PROBE set, which ends the script before `body`.
fn write_script(path: &std::path::Path, body: &str) {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::write(
        path,
        format!("#!/bin/sh\n[ -n \"$PROBE\" ] && exit 0\n{body}"),
    )
    .unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    for _ in 0..100 {
        let run = std::process::Command::new(path)
            .env("PROBE", "1")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .status();
        if !run.is_err_and(|e| e.kind() == std::io::ErrorKind::ExecutableFileBusy) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

/// `/profile add <email>` runs `viy profile add <backend> <email>
/// --in-chat`, shows what it says as it says it, and goes to the account
/// it signed in (kb d208).
#[tokio::test]
async fn profile_add_signs_in_and_goes_to_the_account() {
    let (mut d, state) = rig();
    let bin = ScratchDir::new("route-viy").unwrap();
    // What `viy profile add` leaves: the account listed, its home with the
    // models Codex lists.
    let mut accounts = Accounts::load(state.path()).unwrap();
    accounts.insert(account("new@z.com")).unwrap();
    let after = ScratchDir::new("route-after").unwrap();
    let mut listed = Accounts::load(after.path()).unwrap();
    for a in accounts.all() {
        listed.insert(a.clone()).unwrap();
    }
    listed.save().unwrap();
    std::fs::copy(Accounts::file(after.path()), bin.path().join("after.json")).unwrap();
    let home = accounts.home(&account("new@z.com"));
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(home.join("catalog.json"), catalog().to_string()).unwrap();
    d.chat.places.viy = Some(fake_viy(bin.path(), state.path(), true));
    // On the pod: nothing runs.
    d.chat.command(&d.ctx, "/profile add new@z.com").await;
    assert!(said(&events(&mut d))[0].starts_with("/profile picks a profile's account"));
    d.chat.command(&d.ctx, "/backend chatgpt").await;
    events(&mut d);
    d.chat.command(&d.ctx, "/profile add").await;
    d.chat.command(&d.ctx, "/profile add nope").await;
    assert_eq!(
        said(&events(&mut d)),
        [
            "usage: /profile add <email>",
            "\"nope\": an email, the account's"
        ]
    );
    d.chat.command(&d.ctx, "/profile add New@z.com").await;
    assert_eq!(
        said(&events(&mut d)),
        [
            "signing in chatgpt new@z.com: the browser opens (Esc stops it)",
            "asked: profile add chatgpt new@z.com --in-chat",
            "Opening browser",
            "chatgpt new@z.com: signed in",
            "profile chatgpt new@z.com: Sol (gpt-sol), effort medium",
        ]
    );
    assert_eq!(d.chat.route().profile.as_deref(), Some("new@z.com"));
    // A sign-in that fails leaves the chat where it was.
    d.chat.places.viy = Some(fake_viy(bin.path(), state.path(), false));
    d.chat.command(&d.ctx, "/profile add bad@z.com").await;
    let mut shown = said(&events(&mut d));
    assert_eq!(
        shown.first().map(String::as_str),
        Some("signing in chatgpt bad@z.com: the browser opens (Esc stops it)")
    );
    assert_eq!(
        shown.last().map(String::as_str),
        Some("chatgpt bad@z.com is not signed in: the chat stays where it was")
    );
    // Its two streams, in whichever order they came.
    let mut middle = shown.drain(1..shown.len() - 1).collect::<Vec<_>>();
    middle.sort();
    assert_eq!(
        middle,
        [
            "Opening browser",
            "asked: profile add chatgpt bad@z.com --in-chat",
            "the sign-in did not finish: nothing was added",
        ]
    );
    assert_eq!(d.chat.route().profile.as_deref(), Some("new@z.com"));
}

/// `/profile add` stopped half way (Esc) takes its sign-in down with it:
/// the whole process group, the browser's helpers included.
#[tokio::test]
async fn a_profile_add_stopped_half_way_ends_its_sign_in() {
    let (mut d, _state) = rig();
    let bin = ScratchDir::new("route-viy-stop").unwrap();
    let pid_file = bin.path().join("pid");
    let script = bin.path().join("viy");
    write_script(
        &script,
        &format!(
            "sleep 30 &\necho $! > '{}.tmp'\nmv '{0}.tmp' '{0}'\nwait\n",
            pid_file.display()
        ),
    );
    d.chat.places.viy = Some(script);
    d.chat.command(&d.ctx, "/backend chatgpt").await;
    let Direct { mut chat, ctx, .. } = d;
    let running = tokio::spawn(async move {
        chat.command(&ctx, "/profile add slow@z.com").await;
    });
    let pid = loop {
        if let Ok(text) = std::fs::read_to_string(&pid_file) {
            break text.trim().to_string();
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    };
    running.abort();
    let _ = running.await;
    // Gone, or a zombie waiting for whoever reaps it.
    let stat = std::path::PathBuf::from(format!("/proc/{pid}/stat"));
    let mut alive = true;
    for _ in 0..100 {
        alive = std::fs::read_to_string(&stat).is_ok_and(|s| {
            s.rsplit_once(')')
                .is_some_and(|(_, rest)| !rest.trim_start().starts_with('Z'))
        });
        if !alive {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(!alive, "the sign-in's sleep {pid} still runs");
}

#[test]
fn sign_in_lines_lose_escapes_and_the_code_prompt() {
    assert_eq!(
        sign_in_line("\u{1b}[1mOpening\u{1b}[0m browser\r"),
        Some("Opening browser".into())
    );
    assert_eq!(
        sign_in_line("Paste code here if prompted > Login successful"),
        Some("Login successful".into())
    );
    assert_eq!(sign_in_line("Paste code here if prompted > "), None);
    assert_eq!(sign_in_line("  "), None);
}

/// The footer's gauge follows the route (kb d208): the subscription's
/// window when the turns go there, the pod's again when they come back,
/// and a resumed chat's from the catalog before any turn asks.
#[tokio::test]
async fn the_gauge_takes_the_routes_window() {
    let (mut d, state) = rig();
    add_claude(state.path(), "me@c.com");
    // The pod's, as asked of it.
    d.chat.max_model_len = 524_288;
    d.chat.discovered = true;
    let budgets = |events: &[EventMsg]| -> Vec<u64> {
        events
            .iter()
            .filter_map(|e| match e {
                EventMsg::TokenCount(c) => Some(c.budget),
                _ => None,
            })
            .collect()
    };
    d.chat.command(&d.ctx, "/backend claude").await;
    assert_eq!(budgets(&events(&mut d)), [viy_claude::WINDOW]);
    d.chat.command(&d.ctx, "/backend chatgpt").await;
    assert_eq!(budgets(&events(&mut d)), [380_000]);
    d.chat.command(&d.ctx, "/backend runpod").await;
    assert_eq!(budgets(&events(&mut d)), [524_288]);
    d.chat
        .follow_route(Some(&claude("me@c.com", "opus", "high")));
    assert_eq!(d.chat.max_model_len(), viy_claude::WINDOW);
    d.chat.follow_route(Some(&chatgpt("gpt-mini", "low")));
    assert_eq!(d.chat.max_model_len(), 100_000);
    d.chat.follow_route(None);
    assert_eq!(d.chat.max_model_len(), 524_288);
}

/// A resumed chat whose profile was removed opens on the pod and says so.
#[tokio::test]
async fn a_chat_whose_profile_is_gone_opens_on_the_pod() {
    let (mut d, state) = rig();
    let store = d.chat.sessions.clone().unwrap();
    d.chat.command(&d.ctx, "/backend chatgpt").await;
    d.send("hi").await;
    let first = d.chat.session_id().unwrap();
    d.chat.command(&d.ctx, "/new").await;
    let mut accounts = Accounts::load(state.path()).unwrap();
    accounts.remove(Backend::Chatgpt, "me@x.com");
    accounts.save().unwrap();
    events(&mut d);
    assert!(d.chat.attach_session(&d.ctx, &first).await);
    assert!(!d.chat.on_subscription());
    assert_eq!(
        said(&events(&mut d)),
        [
            "this chat went to chatgpt me@x.com, which is not a profile now: it is on the pod \
          (/backend picks another)"
        ]
    );
    assert_eq!(
        replayed(&d, &store).route,
        Some(chatgpt("gpt-sol", "medium"))
    );
}

#[tokio::test]
async fn backend_without_profiles_still_offers_them_all() {
    let (mut d, state) = rig();
    let mut accounts = Accounts::load(state.path()).unwrap();
    accounts.remove(Backend::Chatgpt, "me@x.com");
    accounts.save().unwrap();
    let (options, _) = answering(&mut d, "/backend", Answer::No).await;
    assert_eq!(options.len(), 5);
    assert_eq!(
        options[2],
        "chatgpt       no profile yet (/profile add <email> once on it)"
    );
    d.chat.command(&d.ctx, "/backend chatgpt").await;
    assert_eq!(
        said(&events(&mut d)),
        [
            "backend chatgpt: no profile yet: /profile add <email> signs one in (nothing is sent \
             until it has one)"
        ]
    );
    assert_eq!(d.chat.route().backend, "chatgpt");
}

/// A pod server that records the pod commands the chat starts.
#[derive(Default)]
struct Commands {
    run: std::sync::Mutex<Vec<(String, String)>>,
}

impl Server for Commands {
    fn ready(self: Arc<Self>) -> BoxFuture<'static, Result<Ready, String>> {
        Box::pin(async { Err("no pod: viy up".into()) })
    }

    fn command(self: Arc<Self>, _ctx: &TurnContext, name: &str, args: &str) -> bool {
        if !crate::chat::POD_COMMANDS.contains(&name) {
            return false;
        }
        self.run.lock().unwrap().push((name.into(), args.into()));
        true
    }
}

/// A pod that is never ready, counting who asked.
#[derive(Default)]
struct NoPod {
    asked: AtomicUsize,
    leased: AtomicUsize,
}

impl Server for NoPod {
    fn turn_lease(&self) -> Result<Option<std::fs::File>, String> {
        self.leased.fetch_add(1, Ordering::SeqCst);
        Err("no pod".into())
    }

    fn ready(self: Arc<Self>) -> BoxFuture<'static, Result<Ready, String>> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Err("no pod: viy up".into()) })
    }
}

#[tokio::test]
async fn a_chat_on_subscription_neither_asks_nor_leases_the_pod() {
    let (mut d, _state) = rig();
    d.chat.command(&d.ctx, "/backend chatgpt").await;
    let ctx = d.ctx.clone();
    let pod = Arc::new(NoPod::default());
    let turns = Arc::new(super::super::ChatTurns::with_server(
        d.chat,
        Arc::clone(&pod) as Arc<dyn Server>,
    ));
    assert_eq!(Arc::clone(&turns).admit(ctx.clone()).await, Ok(()));
    assert!(matches!(turns.turn_lease(), Ok(None)));
    assert_eq!(pod.asked.load(Ordering::SeqCst), 0);
    assert_eq!(pod.leased.load(Ordering::SeqCst), 0);
    turns.with_chat(Chat::use_pod);
    assert_eq!(
        Arc::clone(&turns).admit(ctx).await,
        Err("no pod: viy up".into())
    );
    assert!(turns.turn_lease().is_err());
}

/// Two Claude profiles beside the ChatGPT one: `/backend claude` then
/// `/profile two@c.com` sends the turns to Claude Code in that profile's
/// home, with Claude Code's models and efforts, and the footer names the
/// profile.
#[tokio::test]
async fn backend_claude_sends_the_turns_to_claude_code() {
    let (mut d, state) = rig();
    add_claude(state.path(), "me@c.com");
    add_claude(state.path(), "two@c.com");
    d.chat.settings.reasoning_effort = "xhigh".into();
    d.chat.command(&d.ctx, "/backend claude").await;
    assert_eq!(
        said(&events(&mut d)),
        ["backend claude me@c.com: Claude Opus (opus), effort xhigh \
          (/profile, /model, /effort; /backend picks another)"]
    );
    d.chat.command(&d.ctx, "/profile two@c.com").await;
    let seen = events(&mut d);
    assert_eq!(
        said(&seen),
        ["profile claude two@c.com: Claude Opus (opus), effort xhigh"]
    );
    assert_eq!(
        efforts(&seen),
        [EffortChangedEvent {
            effort: "xhigh".into(),
            backend: Some("claude".into()),
            profile: Some("two@c.com".into()),
            model: Some("opus".into()),
        }]
    );
    assert_eq!(d.chat.max_model_len(), viy_claude::WINDOW);
    assert_eq!(d.chat.route(), claude("two@c.com", "opus", "xhigh"));
    d.send("hi").await;
    let shown = said(&events(&mut d));
    assert!(
        shown.iter().any(|s| s
            .starts_with("connection failed: could not start /nonexistent/claude (")
            && s.ends_with("); install Claude Code or set CLAUDE_BIN")),
        "{shown:?}"
    );
    assert!(!shown.iter().any(|s| s.contains("viy status")), "{shown:?}");
    assert!(d.mock.chat_bodies().is_empty());
    // The profile's home, and the run folder, the user's alone.
    use std::os::unix::fs::PermissionsExt as _;
    for dir in [
        state.path().join("accounts/claude/two@c.com"),
        state.path().join("claude-run"),
    ] {
        let mode = std::fs::metadata(&dir).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700, "{}", dir.display());
    }
    // From another backend, `/backend claude` is the default Claude
    // profile.
    d.chat.command(&d.ctx, "/backend chatgpt").await;
    d.chat.command(&d.ctx, "/backend claude").await;
    assert_eq!(d.chat.route(), claude("me@c.com", "opus", "xhigh"));
}

#[tokio::test]
async fn model_on_claude_takes_its_aliases_and_full_ids() {
    let (mut d, state) = rig();
    add_claude(state.path(), "me@c.com");
    d.chat.command(&d.ctx, "/backend claude").await;
    events(&mut d);
    let (options, _) = answering(&mut d, "/model", Answer::Pick(1)).await;
    assert_eq!(
        options,
        [
            "Claude Opus (opus): the newest Opus, as Claude Code picks it",
            "Claude Sonnet (sonnet): the newest Sonnet, as Claude Code picks it",
            "Claude Haiku (haiku): the newest Haiku, as Claude Code picks it",
            "Claude Fable (fable): the newest Fable, as Claude Code picks it",
        ]
    );
    assert_eq!(d.chat.model(), "sonnet");
    d.chat.command(&d.ctx, "/model claude-opus-5-5").await;
    assert_eq!(
        said(&events(&mut d)),
        ["model claude-opus-5-5 (claude-opus-5-5), effort medium"]
    );
    assert_eq!(
        d.chat.route(),
        claude("me@c.com", "claude-opus-5-5", "medium")
    );
    d.chat.command(&d.ctx, "/model gpt-sol").await;
    assert_eq!(
        said(&events(&mut d)),
        ["Claude offers no gpt-sol: opus, sonnet, haiku, fable, or a full id (claude-...)"]
    );
    // Its efforts, max among them.
    d.chat.command(&d.ctx, "/effort max").await;
    assert_eq!(said(&events(&mut d)), ["reasoning effort = max"]);
    d.chat.command(&d.ctx, "/effort minimal").await;
    assert_eq!(
        said(&events(&mut d)),
        ["usage: /effort low|medium|high|xhigh|max"]
    );
    // A resumed chat goes back to its Claude profile, full id and all.
    d.chat.follow_route(None);
    assert!(!d.chat.on_subscription());
    d.chat
        .follow_route(Some(&claude("me@c.com", "claude-opus-5-5", "max")));
    assert_eq!(d.chat.route(), claude("me@c.com", "claude-opus-5-5", "max"));
}

/// abliteration.ai's models as its `GET /v1/models` lists them (kb f222),
/// less what the route does not read.
fn abliteration_models() -> Value {
    let model = |id: &str, name: &str, window: u64, output: u64, images: bool| {
        let kinds = if images {
            json!(["text", "image"])
        } else {
            json!(["text"])
        };
        json!({"id": id, "display_name": name, "context_length": window,
               "max_output_length": output, "input_modalities": kinds, "is_ready": true,
               "pricing": {"prompt": "0.000001", "completion": "0.000002"}})
    };
    json!({"object": "list", "data": [
        model("abliterated-model", "Abliterated Model", 262_144, 262_134, true),
        model("abliterated-model-large-v2", "Abliterated Large v2", 1_000_000, 999_990, false),
        model("abliterated-model-large-flash", "Abliterated Large Flash", 1_048_576, 262_144, true),
    ]})
}

/// Makes `email` an abliteration.ai profile in the registry `state`
/// holds, its home holding the key `ak_test` and a fresh model list.
fn abliteration_profile(state: &std::path::Path, email: &str, listed: bool) {
    let me = Account {
        backend: Backend::Abliteration,
        email: email.into(),
        plan: None,
    };
    let mut accounts = Accounts::load(state).unwrap();
    if listed {
        accounts.insert(me.clone()).unwrap();
        accounts.save().unwrap();
    }
    let home = viy_abliteration::Home::new(accounts.home(&me));
    std::fs::create_dir_all(&home.dir).unwrap();
    home.set_key("ak_test").unwrap();
    std::fs::write(home.catalog_file(), abliteration_models().to_string()).unwrap();
}

/// The chat's abliteration.ai is its mock server.
fn abliteration_rig(d: &mut Direct) {
    d.chat.places.abliteration = Some(d.mock.uri());
}

/// kb d210: `/backend abliteration` sends the turns to abliteration.ai's
/// API with the profile's key, the effort as a field, and the model's own
/// reply budget and images; the pod's come back with the pod.
#[tokio::test]
async fn backend_abliteration_sends_the_turns_to_its_api_with_the_key() {
    let (mut d, state) = rig();
    abliteration_profile(state.path(), "me@a.com", true);
    abliteration_rig(&mut d);
    let pod = (d.chat.settings.max_tokens, d.chat.settings.max_images);
    d.chat.command(&d.ctx, "/backend abliteration").await;
    let seen = events(&mut d);
    // The mock has no balance to give: none is said.
    assert_eq!(
        said(&seen),
        ["backend abliteration me@a.com: Abliterated Large Flash \
             (abliterated-model-large-flash), effort high (/profile, /model, /effort; /backend \
             picks another)"]
    );
    let shown = efforts(&seen).pop().unwrap();
    assert_eq!(
        (shown.backend.as_deref(), shown.model.as_deref()),
        (Some("abliteration"), Some("abliterated-model-large-flash"))
    );
    assert_eq!(d.chat.max_model_len, 1_048_576);
    // An eighth of the window: the rest is the history's.
    assert_eq!(d.chat.settings.max_tokens, 131_072);
    assert_eq!(d.chat.settings.max_images, pod.1.min(4));
    // A title thinks as little as the API lets it: Abliterated Model spent
    // 2048 tokens thinking at `low` and gave no title (bench s1, 2026-12-06).
    assert_eq!(d.chat.settings.least_effort, "none");
    d.send("hi").await;
    let body = d
        .mock
        .chat_bodies()
        .into_iter()
        .find(|b| b["stream"] == true)
        .unwrap();
    assert_eq!(body["model"], "abliterated-model-large-flash");
    assert_eq!(body["reasoning_effort"], "high");
    assert_eq!(body["max_tokens"], 131_072);
    assert!(body.get("top_k").is_none() && body.get("chat_template_kwargs").is_none());
    let sent = d
        .mock
        .requests()
        .into_iter()
        .find(|r| r.path == "/v1/chat/completions")
        .unwrap();
    assert_eq!(sent.header("authorization"), Some("Bearer ak_test"));
    // A model that reads no images gets none.
    d.chat
        .command(&d.ctx, "/model abliterated-model-large-v2")
        .await;
    assert_eq!(d.chat.settings.max_images, 0);
    assert_eq!(d.chat.settings.max_tokens, 125_000);
    assert_eq!(d.chat.settings.reasoning_effort, "high");
    d.chat.command(&d.ctx, "/backend runpod").await;
    assert_eq!(
        (d.chat.settings.max_tokens, d.chat.settings.max_images),
        pod
    );
    assert_eq!(d.chat.settings.least_effort, "low");
    // A resumed chat takes the window and budget from the list the home
    // keeps.
    d.chat.follow_route(Some(&Route {
        backend: "abliteration".into(),
        profile: Some("me@a.com".into()),
        model: Some("abliterated-model".into()),
        effort: Some("xhigh".into()),
    }));
    assert!(d.chat.on_subscription());
    assert_eq!(d.chat.max_model_len, 262_144);
    assert_eq!(d.chat.settings.max_tokens, 32_768);
}

/// kb d213, d215: a profile's turns carry the key its home holds.
#[tokio::test]
async fn the_turns_carry_the_key_the_home_holds() {
    let (mut d, state) = rig();
    abliteration_profile(state.path(), "me@a.com", true);
    let me = Account {
        backend: Backend::Abliteration,
        email: "me@a.com".into(),
        plan: None,
    };
    let home = viy_abliteration::Home::new(Accounts::load(state.path()).unwrap().home(&me));
    home.set_key("ak_held").unwrap();
    d.chat.places.abliteration = Some(d.mock.uri());
    d.chat.command(&d.ctx, "/backend abliteration").await;
    d.send("hi").await;
    let sent = d
        .mock
        .requests()
        .into_iter()
        .find(|r| r.path == "/v1/chat/completions")
        .unwrap();
    assert_eq!(sent.header("authorization"), Some("Bearer ak_held"));
}

/// `line` with each secret the chat asks for answered in turn (`None`:
/// none given); the prompts and the events.
async fn with_secrets(
    d: &mut Direct,
    line: &str,
    answers: Vec<Option<&'static str>>,
) -> (Vec<String>, Vec<EventMsg>) {
    let (ctx, mut rx) = TurnContext::attended_detached();
    let (stop, mut stopped) = tokio::sync::oneshot::channel::<()>();
    let answering = {
        let ctx = ctx.clone();
        tokio::spawn(async move {
            let (mut prompts, mut seen) = (Vec::new(), Vec::new());
            let mut answers = answers.into_iter();
            let mut done = false;
            loop {
                let event = if done {
                    rx.try_recv().ok()
                } else {
                    tokio::select! {
                        event = rx.recv() => event,
                        _ = &mut stopped => {
                            done = true;
                            rx.try_recv().ok()
                        }
                    }
                };
                let Some(event) = event else {
                    break;
                };
                if let EventMsg::SecretRequest(q) = &event.msg {
                    prompts.push(q.prompt.clone());
                    let answer = answers.next().flatten().map(viy_protocol::Secret::new);
                    ctx.answer_secret(&q.question_id, answer);
                }
                seen.push(event.msg);
            }
            (prompts, seen)
        })
    };
    d.chat.command(&ctx, line).await;
    let _ = stop.send(());
    tokio::time::timeout(std::time::Duration::from_secs(10), answering)
        .await
        .unwrap()
        .unwrap()
}

/// kb d210, d215: on abliteration.ai, `/profile add` asks for the key in
/// the hidden-input box and hands it to `viy profile add` on its stdin;
/// none given stops it, and nothing is added.
#[tokio::test]
async fn profile_add_on_abliteration_takes_the_key_hidden() {
    let (mut d, state) = rig();
    let bin = ScratchDir::new("route-abliteration-add").unwrap();
    abliteration_profile(state.path(), "me@a.com", true);
    abliteration_profile(state.path(), "new@a.com", false);
    abliteration_rig(&mut d);
    let mut accounts = Accounts::load(state.path()).unwrap();
    accounts
        .insert(Account {
            backend: Backend::Abliteration,
            email: "new@a.com".into(),
            plan: None,
        })
        .unwrap();
    let after = ScratchDir::new("route-abliteration-after").unwrap();
    let mut listed = Accounts::load(after.path()).unwrap();
    for a in accounts.all() {
        listed.insert(a.clone()).unwrap();
    }
    listed.save().unwrap();
    let got = bin.path().join("got");
    let viy = bin.path().join("viy");
    write_script(
        &viy,
        &format!(
            "echo \"asked: $*\"\nprintf '\\036secret abliteration.ai API key for new@a.com: \\n'\n\
             read key || exit 1\n\
             echo \"$key\" > '{got}'\ncp '{after}' '{state}'\n\
             echo 'abliteration new@a.com: key works'\n",
            got = got.display(),
            after = Accounts::file(after.path()).display(),
            state = Accounts::file(state.path()).display(),
        ),
    );
    d.chat.places.viy = Some(viy);
    d.chat.command(&d.ctx, "/backend abliteration").await;
    events(&mut d);
    // No key given: nothing is added.
    let (prompts, seen) = with_secrets(&mut d, "/profile add new@a.com", vec![None]).await;
    assert_eq!(prompts, ["abliteration.ai API key for new@a.com:"]);
    assert_eq!(
        said(&seen),
        [
            "adding abliteration new@a.com: the box below asks for its API key (Esc stops it)",
            "asked: profile add abliteration new@a.com --in-chat",
            "abliteration new@a.com was not added: the chat stays where it was",
        ]
    );
    assert!(!got.exists());
    assert_eq!(d.chat.route().profile.as_deref(), Some("me@a.com"));
    // Given: added, and the turns go there.
    let (_, seen) = with_secrets(&mut d, "/profile add new@a.com", vec![Some("ak_new")]).await;
    assert_eq!(std::fs::read_to_string(&got).unwrap(), "ak_new\n");
    let said = said(&seen);
    assert_eq!(said[2], "abliteration new@a.com: key works");
    assert!(
        said[3].starts_with("profile abliteration new@a.com: Abliterated Large Flash"),
        "{said:?}"
    );
    assert_eq!(d.chat.route().profile.as_deref(), Some("new@a.com"));
}

/// The keys the chat's requests to abliteration.ai carried, once each, in
/// the order they were first sent.
fn keys_sent(d: &Direct) -> Vec<String> {
    let mut keys: Vec<String> = Vec::new();
    for r in d.mock.requests() {
        if r.path == "/v1/chat/completions"
            && let Some(key) = r.header("authorization")
            && !keys.iter().any(|k| k == key)
        {
            keys.push(key.to_string());
        }
    }
    keys
}

/// The home of the abliteration.ai profile `email` in `state`, its key
/// gone as viy 0.3.x left it with tok: naming a vault entry.
fn keyless_home(state: &std::path::Path, email: &str) -> viy_abliteration::Home {
    let me = Account {
        backend: Backend::Abliteration,
        email: email.into(),
        plan: None,
    };
    let home = viy_abliteration::Home::new(Accounts::load(state).unwrap().home(&me));
    std::fs::write(
        home.key_file(),
        format!("{{\"vault\":\"abliteration-{email}\"}}\n"),
    )
    .unwrap();
    home
}

/// An abliteration.ai profile whose home has no key: the chat goes to it
/// and says so, at `/backend` and when a chat on it opens again, sends no
/// turn and no summary, and `/login` asks for a key in the hidden-input
/// box, after which the turns carry it. A second `/login` replaces the
/// key the chat's client already holds.
#[tokio::test]
async fn login_gives_a_keyless_abliteration_profile_its_key() {
    let (mut d, state) = rig();
    abliteration_profile(state.path(), "me@a.com", true);
    abliteration_rig(&mut d);
    let home = keyless_home(state.path(), "me@a.com");
    d.chat.command(&d.ctx, "/backend abliteration").await;
    let no_key = "abliteration me@a.com has no API key: /login gives it one";
    let waits = format!("{no_key} (nothing is sent until it has one)");
    assert_eq!(
        said(&events(&mut d)),
        [
            "backend abliteration me@a.com: Abliterated Large Flash \
             (abliterated-model-large-flash), effort high (/profile, /model, /effort; /backend \
             picks another)",
            waits.as_str(),
        ]
    );
    assert_eq!(d.chat.missing_key(), Some(format!("not sent: {no_key}")));
    d.chat.command(&d.ctx, "/compact").await;
    assert_eq!(said(&events(&mut d)), [format!("/compact: {no_key}")]);
    // A chat on it, opened again, says so first.
    let route = d.chat.route();
    d.chat.follow_route(Some(&route));
    d.chat.say_route_note(&d.ctx);
    assert_eq!(said(&events(&mut d)), [waits]);
    // What `viy profile login abliteration me@a.com --in-chat` does: asks
    // for the key, with the box's title and steps, and keeps it.
    let bin = ScratchDir::new("route-login").unwrap();
    let viy = bin.path().join("viy");
    write_script(
        &viy,
        &format!(
            "echo \"asked: $*\"\n\
             printf '\\036secret {{\"prompt\":\"API key for me@a.com\",\"title\":\"abliteration.ai API key\",\"steps\":[\"1. Open the console.\"]}}\\n'\n\
             read key || exit 1\n\
             printf '{{\"key\": \"%s\"}}\\n' \"$key\" > '{file}'\n\
             echo 'abliteration me@a.com: key works'\n",
            file = home.key_file().display(),
        ),
    );
    d.chat.places.viy = Some(viy);
    let asking = [
        "a new API key for abliteration me@a.com: the box below asks for it (Esc stops it)",
        "asked: profile login abliteration me@a.com --in-chat",
    ];
    // None given: no key still.
    let (prompts, seen) = with_secrets(&mut d, "/login", vec![None]).await;
    assert_eq!(prompts, ["API key for me@a.com"]);
    let asked = seen.iter().find_map(|e| match e {
        EventMsg::SecretRequest(q) => Some(q.clone()),
        _ => None,
    });
    assert_eq!(
        asked.map(|q| (q.title, q.steps)),
        Some((
            Some("abliteration.ai API key".into()),
            vec!["1. Open the console.".into()]
        ))
    );
    assert_eq!(
        said(&seen),
        [
            asking[0],
            asking[1],
            "abliteration me@a.com was given no new key"
        ]
    );
    assert!(d.chat.missing_key().is_some());
    // Given: the chat stays on the profile and its turns carry the key.
    // Signing in again picks nothing: new chats start where they did.
    let pick = state.path().join(PICK_FILE);
    std::fs::write(&pick, "{\"backend\":\"pod\",\"effort\":\"low\"}\n").unwrap();
    let (_, seen) = with_secrets(&mut d, "/login", vec![Some("ak_new")]).await;
    assert_eq!(
        last_pick(state.path()),
        "{\"backend\":\"pod\",\"effort\":\"low\"}\n"
    );
    assert_eq!(
        said(&seen),
        [
            asking[0],
            asking[1],
            "abliteration me@a.com: key works",
            "login abliteration me@a.com: Abliterated Large Flash \
             (abliterated-model-large-flash), effort high",
        ]
    );
    assert_eq!(d.chat.missing_key(), None);
    d.send("hi").await;
    assert_eq!(keys_sent(&d), ["Bearer ak_new"]);
    // A new key for a key the chat already sent with.
    with_secrets(&mut d, "/login", vec![Some("ak_newer")]).await;
    d.send("again").await;
    assert_eq!(keys_sent(&d), ["Bearer ak_new", "Bearer ak_newer"]);
    // The engine sends a turn now.
    let ctx = d.ctx.clone();
    let turns = Arc::new(super::super::ChatTurns::new(d.chat));
    assert_eq!(Arc::clone(&turns).admit(ctx).await, Ok(()));
}

/// The engine gives the line back with the warning while the profile has
/// no key; `viy exec`, which takes no slash commands, says to sign in at
/// the terminal, there and in the API's own error.
#[tokio::test]
async fn a_keyless_profile_says_where_to_sign_in() {
    let (mut d, state) = rig();
    abliteration_profile(state.path(), "me@a.com", true);
    abliteration_rig(&mut d);
    keyless_home(state.path(), "me@a.com");
    d.chat.end_with("exec");
    d.chat.follow_route(Some(&Route {
        backend: "abliteration".into(),
        profile: Some("me@a.com".into()),
        model: Some("abliterated-model-large-flash".into()),
        effort: Some("high".into()),
    }));
    d.send("hi").await;
    let shown = said(&events(&mut d));
    assert!(
        shown.iter().any(|s| s.contains(
            "abliteration.ai: no API key (none is kept in the profile's folder): viy profile \
             login abliteration me@a.com gives the profile one"
        )),
        "{shown:?}"
    );
    assert!(keys_sent(&d).is_empty());
    let ctx = d.ctx.clone();
    let turns = Arc::new(super::super::ChatTurns::new(d.chat));
    assert_eq!(
        Arc::clone(&turns).admit(ctx).await,
        Err(
            "not sent: abliteration me@a.com has no API key: viy profile login abliteration \
             me@a.com gives it one"
                .into()
        )
    );
}

/// A keyless profile with no model list kept cannot be gone to: the
/// warning names the terminal command, as `/login` needs the chat on it.
#[tokio::test]
async fn a_keyless_profile_without_a_model_list_is_signed_in_at_the_terminal() {
    let (mut d, state) = rig();
    abliteration_profile(state.path(), "me@a.com", true);
    abliteration_rig(&mut d);
    let home = keyless_home(state.path(), "me@a.com");
    std::fs::remove_file(home.catalog_file()).unwrap();
    d.chat.command(&d.ctx, "/backend abliteration").await;
    assert_eq!(
        said(&events(&mut d)),
        [
            "abliteration me@a.com has no API key: viy profile login abliteration me@a.com \
             gives it one, at a terminal (this chat stays where it was)"
        ]
    );
    assert!(!d.chat.on_subscription());
}

/// `/login` signs in the chat's profile: on the pod, on a subscription
/// with no profile, and with an argument, it says what it does instead.
#[tokio::test]
async fn login_needs_the_chat_on_a_profile() {
    let (mut d, _state) = rig();
    d.chat.command(&d.ctx, "/login").await;
    assert_eq!(
        said(&events(&mut d)),
        [
            "/login signs in again the profile a chat on a subscription is on; the pod needs no \
             sign-in (/backend chatgpt, claude or abliteration first)"
        ]
    );
    d.chat.command(&d.ctx, "/backend claude").await;
    events(&mut d);
    d.chat.command(&d.ctx, "/login").await;
    d.chat.command(&d.ctx, "/login me@x.com").await;
    assert_eq!(
        said(&events(&mut d)),
        [
            "/login: no Claude profile on this chat: /profile add <email> adds one, /profile \
             picks one (/backend picks another backend)",
            "usage: /login (it signs in the chat's profile; /profile picks another)",
        ]
    );
}

/// The last pick is where a new chat starts, as Codex and Claude Code
/// start one on the model `/model` saved, and each chat keeps its own:
/// chat A picks Mini, chat B Sol at high; viy opened again starts on Sol
/// at high, A resumed is still on Mini, and a new chat after A is on Sol.
#[tokio::test]
async fn a_new_chat_starts_where_the_user_last_picked_and_each_chat_keeps_its_own() {
    let (mut d, state) = rig();
    let store = d.chat.sessions.clone().unwrap();
    // Nothing picked yet: viy opens on the pod.
    let fresh = reopened(state.path());
    assert!(!fresh.chat.on_subscription());
    assert!(!state.path().join(PICK_FILE).exists());
    // Chat A: Mini.
    d.chat.command(&d.ctx, "/backend chatgpt").await;
    d.chat.command(&d.ctx, "/model gpt-mini").await;
    d.send("a").await;
    let a = d.chat.session_id().unwrap();
    // Chat B starts on Mini, the last pick, and picks Sol at high.
    d.chat.command(&d.ctx, "/new").await;
    assert_eq!(d.chat.route(), chatgpt("gpt-mini", "medium"));
    d.chat.command(&d.ctx, "/model gpt-sol").await;
    d.chat.command(&d.ctx, "/effort high").await;
    d.send("b").await;
    assert_eq!(
        last_pick(state.path()),
        "{\"backend\":\"chatgpt\",\"profile\":\"me@x.com\",\"model\":\"gpt-sol\",\
         \"effort\":\"high\"}\n"
    );
    // viy opened again: its new chat is on Sol at high, the footer says
    // so, and its log keeps it.
    let mut again = reopened(state.path());
    assert_eq!(again.chat.route(), chatgpt("gpt-sol", "high"));
    assert_eq!(again.chat.max_model_len(), 380_000);
    let seen = events(&mut again);
    assert_eq!(
        efforts(&seen),
        [EffortChangedEvent {
            effort: "high".into(),
            backend: Some("chatgpt".into()),
            profile: Some("me@x.com".into()),
            model: Some("gpt-sol".into()),
        }]
    );
    again.send("c").await;
    let again_store = again.chat.sessions.clone().unwrap();
    assert_eq!(
        replayed(&again, &again_store).route,
        Some(chatgpt("gpt-sol", "high"))
    );
    // Chat A resumed: Mini, as A was left; resuming picks nothing.
    events(&mut d);
    assert!(d.chat.attach_session(&d.ctx, &a).await);
    assert_eq!(d.chat.route(), chatgpt("gpt-mini", "medium"));
    assert!(last_pick(state.path()).contains("\"gpt-sol\""));
    // A left for a new chat: Sol at high, kept in the new chat's log.
    events(&mut d);
    d.chat.command(&d.ctx, "/new").await;
    assert_eq!(d.chat.route(), chatgpt("gpt-sol", "high"));
    let seen = events(&mut d);
    assert_eq!(
        efforts(&seen)
            .last()
            .map(|e| (e.model.clone(), e.effort.clone())),
        Some((Some("gpt-sol".into()), "high".into()))
    );
    d.send("d").await;
    assert_eq!(replayed(&d, &store).route, Some(chatgpt("gpt-sol", "high")));
    // And A's log still says Mini.
    let st = crate::sessions::replay(&store.path_of(&a)).unwrap();
    assert_eq!(st.route, Some(chatgpt("gpt-mini", "medium")));
}

/// The pod's `/effort` is a pick too: the chat's log keeps it for resume,
/// and new chats start on it.
#[tokio::test]
async fn the_pods_effort_is_kept_for_the_chat_and_for_new_chats() {
    let (mut d, state) = rig();
    let store = d.chat.sessions.clone().unwrap();
    d.chat.command(&d.ctx, "/effort low").await;
    assert_eq!(said(&events(&mut d)), ["reasoning effort = low"]);
    d.send("hi").await;
    let first = d.chat.session_id().unwrap();
    assert_eq!(replayed(&d, &store).route, Some(pod("low")));
    assert_eq!(
        last_pick(state.path()),
        "{\"backend\":\"pod\",\"effort\":\"low\"}\n"
    );
    // A new chat starts on low, and picks xhigh.
    d.chat.command(&d.ctx, "/new").await;
    assert_eq!(d.chat.settings.reasoning_effort, "low");
    d.chat.command(&d.ctx, "/effort xhigh").await;
    // viy opened again: on the pod at xhigh.
    let again = reopened(state.path());
    assert!(!again.chat.on_subscription());
    assert_eq!(again.chat.settings.reasoning_effort, "xhigh");
    // The first chat resumed: low, as it was left.
    assert!(d.chat.attach_session(&d.ctx, &first).await);
    assert_eq!(d.chat.settings.reasoning_effort, "low");
    // `/backend runpod` on the pod is a pick of the pod.
    d.chat.command(&d.ctx, "/backend chatgpt").await;
    d.chat.command(&d.ctx, "/backend runpod").await;
    assert_eq!(
        last_pick(state.path()),
        "{\"backend\":\"pod\",\"effort\":\"low\"}\n"
    );
}

/// A last pick on a profile that is gone: a new chat is on the pod, and
/// says why.
#[tokio::test]
async fn a_last_pick_whose_profile_is_gone_starts_new_chats_on_the_pod() {
    let (mut d, state) = rig();
    d.chat.command(&d.ctx, "/backend chatgpt").await;
    let mut accounts = Accounts::load(state.path()).unwrap();
    accounts.remove(Backend::Chatgpt, "me@x.com");
    accounts.save().unwrap();
    events(&mut d);
    d.chat.command(&d.ctx, "/new").await;
    assert!(!d.chat.on_subscription());
    assert_eq!(
        said(&events(&mut d)),
        [
            "new chat",
            "new chats go to chatgpt me@x.com, which is not a profile now: this one is on the \
             pod (/backend picks another)",
        ]
    );
    let again = reopened(state.path());
    assert!(!again.chat.on_subscription());
}
