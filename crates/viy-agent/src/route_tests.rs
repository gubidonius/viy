//! `/backend`, `/model` and `/effort` (kb d204). The catalog is the one a
//! Codex home keeps, so no Codex runs: a turn on ChatGPT here meets a
//! CODEX_BIN that is not there, which shows where it went. The app-server
//! itself is viy-codex's to test.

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

/// A chat whose Codex home holds a fresh catalog and whose CODEX_BIN is
/// not there.
fn rig() -> (Direct, ScratchDir) {
    let state = ScratchDir::new("route").unwrap();
    let mut d = direct(
        json!([{"stream": [{"content": "from the pod"}]}]),
        &[("CODEX_BIN", "/nonexistent/codex")],
    );
    d.chat.places.state_dir = state.path().to_path_buf();
    let home = state.path().join("codex");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(home.join("catalog.json"), catalog().to_string()).unwrap();
    (d, state)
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
        backend: CHATGPT.into(),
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
        [
            "backend chatgpt: Sol (gpt-sol), effort medium, on your ChatGPT subscription \
          (/model, /effort; /backend pod goes back)"
        ]
    );
    assert_eq!(
        efforts(&seen),
        [EffortChangedEvent {
            effort: "medium".into(),
            model: Some("ChatGPT gpt-sol".into()),
        }]
    );
    assert!(d.chat.on_chatgpt());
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
async fn backend_pod_goes_back_to_the_pod() {
    let (mut d, _state) = rig();
    d.chat.settings.reasoning_effort = "xhigh".into();
    d.chat.command(&d.ctx, "/backend chatgpt").await;
    d.chat.command(&d.ctx, "/effort low").await;
    events(&mut d);
    d.chat.command(&d.ctx, "/backend pod").await;
    let seen = events(&mut d);
    assert_eq!(said(&seen), ["backend pod: m, effort xhigh"]);
    assert_eq!(efforts(&seen)[0].model, None);
    assert!(!d.chat.on_chatgpt());
    d.send("hi").await;
    let sent = d.mock.chat_bodies();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["model"], "m");
    assert!(sent[0].get("reasoning_effort").is_none());
    assert_eq!(sent[0]["chat_template_kwargs"]["reasoning_effort"], "xhigh");
}

#[tokio::test]
async fn backend_without_a_name_is_a_pick() {
    let (mut d, _state) = rig();
    let (options, seen) = answering(&mut d, "/backend", Answer::Pick(1)).await;
    assert_eq!(options.len(), 2);
    assert!(options[0].starts_with("pod      m:"), "{options:?}");
    assert!(options[1].starts_with("chatgpt  your ChatGPT subscription"));
    assert!(d.chat.on_chatgpt());
    assert!(said(&seen)[0].starts_with("backend chatgpt: Sol"));
    // Cancelled: nothing changes.
    answering(&mut d, "/backend", Answer::No).await;
    assert!(d.chat.on_chatgpt());
}

#[tokio::test]
async fn model_picks_and_the_effort_follows_what_it_takes() {
    let (mut d, _state) = rig();
    d.chat.command(&d.ctx, "/model").await;
    assert_eq!(
        said(&events(&mut d)),
        ["model m: the pod's (/backend chatgpt to pick ChatGPT's)"]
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
async fn effort_takes_the_models_levels_on_chatgpt_and_rps_on_the_pod() {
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
    // A new chat goes on where this one went.
    d.chat.command(&d.ctx, "/new").await;
    d.send("again").await;
    assert_ne!(d.chat.session_id().unwrap(), first);
    assert_eq!(replayed(&d, &store).route, Some(chatgpt("gpt-sol", "high")));
    // Back on the pod, then resuming the first chat goes to ChatGPT.
    d.chat.command(&d.ctx, "/backend pod").await;
    events(&mut d);
    assert!(d.chat.attach_session(&d.ctx, &first).await);
    assert_eq!(d.chat.route(), chatgpt("gpt-sol", "high"));
    assert_eq!(
        efforts(&events(&mut d)),
        [EffortChangedEvent {
            effort: "high".into(),
            model: Some("ChatGPT gpt-sol".into()),
        }]
    );
}

#[test]
fn a_chat_that_never_chose_is_on_the_pod() {
    let (mut d, _state) = rig();
    d.chat.use_chatgpt("gpt-sol", "high", None);
    d.chat.follow_route(None);
    assert!(!d.chat.on_chatgpt());
    assert_eq!(d.chat.model(), "m");
    d.chat.follow_route(Some(&chatgpt("gpt-mini", "low")));
    assert_eq!(d.chat.route(), chatgpt("gpt-mini", "low"));
    // A route without a model is no route.
    d.chat.follow_route(Some(&Route {
        backend: CHATGPT.into(),
        model: None,
        effort: None,
    }));
    assert!(!d.chat.on_chatgpt());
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
async fn a_chat_on_chatgpt_neither_asks_nor_leases_the_pod() {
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
