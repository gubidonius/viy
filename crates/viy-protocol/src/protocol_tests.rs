use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;

use super::*;

fn round_trip<T>(value: &T, expected: Value)
where
    T: serde::Serialize + serde::de::DeserializeOwned + PartialEq + std::fmt::Debug,
{
    let json = serde_json::to_value(value).unwrap();
    assert_eq!(json, expected);
    assert_eq!(&serde_json::from_value::<T>(json).unwrap(), value);
}

#[test]
fn events_are_tagged_like_codex() {
    round_trip(
        &Event {
            id: "1".into(),
            msg: EventMsg::AgentMessageContentDelta(DeltaEvent {
                delta: "Hai".into(),
            }),
        },
        json!({"id": "1", "msg": {"type": "agent_message_content_delta", "delta": "Hai"}}),
    );
    round_trip(
        &EventMsg::TurnComplete(TurnCompleteEvent {
            turn_id: "t1".into(),
            outcome: TurnOutcome::Failed {
                message: "HTTP 503".into(),
            },
        }),
        json!({"type": "turn_complete", "turn_id": "t1",
               "outcome": {"kind": "failed", "message": "HTTP 503"}}),
    );
    round_trip(
        &EventMsg::Background(BackgroundEvent {
            task: BackgroundTask::Helper { n: 2 },
            state: BackgroundState::Running,
            progress: None,
        }),
        json!({"type": "background", "task": {"kind": "helper", "n": 2},
               "state": "running", "progress": null}),
    );
    round_trip(
        &EventMsg::HistoryRewritten(HistoryRewrittenEvent {
            reason: RewriteReason::Rewind,
            items: vec![
                HistoryItem::User { text: "hi".into() },
                HistoryItem::Notice(NoticeEvent {
                    level: NoticeLevel::Warn,
                    code: "length_cut".into(),
                    message: "cut at max_tokens".into(),
                }),
            ],
        }),
        json!({"type": "history_rewritten", "reason": "rewind", "items": [
            {"type": "user", "text": "hi"},
            {"type": "notice", "level": "warn", "code": "length_cut",
             "message": "cut at max_tokens"}]}),
    );
}

#[test]
fn ops_are_tagged_like_events() {
    round_trip(
        &Submission {
            id: "2".into(),
            op: Op::UserTurn {
                text: "What is a haiku?".into(),
                images: Vec::new(),
            },
        },
        json!({"id": "2", "op": {"type": "user_turn", "text": "What is a haiku?"}}),
    );
    // A message's images (kb d191): a file and the clipboard's picture.
    round_trip(
        &Op::UserTurn {
            text: "[Image #1] or [Image #2]?".into(),
            images: vec![
                ImageInput::File {
                    path: "/tmp/a.png".into(),
                },
                ImageInput::DataUrl {
                    url: "data:image/png;base64,AA".into(),
                },
            ],
        },
        json!({"type": "user_turn", "text": "[Image #1] or [Image #2]?", "images": [
            {"kind": "file", "path": "/tmp/a.png"},
            {"kind": "data_url", "url": "data:image/png;base64,AA"}]}),
    );
    round_trip(&Op::Interrupt, json!({"type": "interrupt"}));
    round_trip(
        &Op::Shell {
            command: "ls -la".into(),
            model_sees: false,
        },
        json!({"type": "shell", "command": "ls -la", "model_sees": false}),
    );
    round_trip(
        &Op::QuestionAnswer {
            id: "q1".into(),
            answer: Answer::Always,
        },
        json!({"type": "question_answer", "id": "q1", "answer": "always"}),
    );
    round_trip(
        &Op::EnhancePrompt {
            request_id: 3,
            text: "fix it".into(),
            rethink: false,
        },
        json!({"type": "enhance_prompt", "request_id": 3, "text": "fix it"}),
    );
    round_trip(
        &EventMsg::PromptEnhanced(PromptEnhancedEvent {
            request_id: 3,
            outcome: EnhanceOutcome::Enhanced {
                text: "Fix it".into(),
            },
        }),
        json!({"type": "prompt_enhanced", "request_id": 3,
            "outcome": {"kind": "enhanced", "text": "Fix it"}}),
    );
    round_trip(
        &Op::EnhancePrompt {
            request_id: 4,
            text: String::new(),
            rethink: true,
        },
        json!({"type": "enhance_prompt", "request_id": 4, "text": "", "rethink": true}),
    );
    round_trip(
        &EventMsg::PromptEnhanced(PromptEnhancedEvent {
            request_id: 4,
            outcome: EnhanceOutcome::Advice {
                verdict: "Weak".into(),
                options: vec![Suggestion {
                    title: "T".into(),
                    why: "W".into(),
                    text: "do x".into(),
                }],
            },
        }),
        json!({"type": "prompt_enhanced", "request_id": 4,
            "outcome": {"kind": "advice", "verdict": "Weak",
                "options": [{"title": "T", "why": "W", "text": "do x"}]}}),
    );
}

#[test]
fn a_question_is_a_request_event() {
    round_trip(
        &EventMsg::QuestionRequest(QuestionRequestEvent {
            question_id: "q1".into(),
            question: Question::yes_no(Some(QuestionKind::Destructive), "  run it?"),
        }),
        json!({"type": "question_request", "question_id": "q1", "question": {
            "kind": "destructive", "prompt": "  run it?", "choices": "yes_no",
            "default": "no", "unattended": "no"}}),
    );
    round_trip(
        &EventMsg::ShutdownComplete,
        json!({"type": "shutdown_complete"}),
    );
}

#[test]
fn question_kinds_serialize_as_rpctl_names_them() {
    // The question kinds, in their recorded order.
    let kinds = [
        QuestionKind::Destructive,
        QuestionKind::SecretRead,
        QuestionKind::Consult,
        QuestionKind::Network,
        QuestionKind::Fetch,
        QuestionKind::ProtectedWrite,
        QuestionKind::Unsandboxed,
    ];
    let names: Vec<Value> = kinds
        .iter()
        .map(|k| serde_json::to_value(k).unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "destructive",
            "secret_read",
            "consult",
            "network",
            "fetch",
            "protected_write",
            "unsandboxed"
        ]
    );
}

#[test]
fn an_approval_answers_no_by_default_and_unattended() {
    let q = Question::yes_no_always(Some(QuestionKind::Network), "  run it with network access?");
    assert_eq!(q.choices, Choices::YesNoAlways);
    assert_eq!((q.default, q.unattended), (Answer::No, Answer::No));
    let q = Question::yes_no(None, "  mount it read-write?");
    assert_eq!((q.kind, q.choices), (None, Choices::YesNo));
    assert_eq!((q.default, q.unattended), (Answer::No, Answer::No));
}

#[test]
fn a_secret_is_a_request_answered_by_its_own_op_and_never_shown() {
    round_trip(
        &EventMsg::SecretRequest(SecretRequestEvent {
            question_id: "q2".into(),
            prompt: "  tok PIN:".into(),
            ..Default::default()
        }),
        json!({"type": "secret_request", "question_id": "q2", "prompt": "  tok PIN:"}),
    );
    let op = Op::SecretAnswer {
        id: "q2".into(),
        secret: Some(Secret::new("1357")),
    };
    round_trip(
        &op,
        json!({"type": "secret_answer", "id": "q2", "secret": "1357"}),
    );
    assert!(!format!("{op:?}").contains("1357"));
    round_trip(
        &Op::SecretAnswer {
            id: "q2".into(),
            secret: None,
        },
        json!({"type": "secret_answer", "id": "q2", "secret": null}),
    );
}
