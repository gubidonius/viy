use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;

use pretty_assertions::assert_eq;
use serde_json::json;
use viy_testkit::http::FakeHttp;
use viy_testkit::http::Piece;
use viy_testkit::http::Reply;

use super::*;

const BASE: &str = "https://api.example.test";

/// An Api over `replies` whose key source answers `key` and counts its
/// reads.
fn rig(
    replies: Vec<Reply>,
    key: Result<&'static str, &'static str>,
) -> (Api, Arc<FakeHttp>, Arc<AtomicUsize>) {
    let http = Arc::new(FakeHttp::new(replies));
    let reads = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&reads);
    let source: KeySource = Arc::new(move || {
        counted.fetch_add(1, Ordering::SeqCst);
        key.map(str::to_string).map_err(str::to_string)
    });
    let api = Api::new(
        Arc::clone(&http) as Arc<dyn HttpClient>,
        BASE,
        source,
        "viy profile login abliteration me@x.com",
    );
    (api, http, reads)
}

fn chat_request() -> Request {
    Request::new(Method::POST, format!("{BASE}/v1/chat/completions"))
        .header("Authorization", "Bearer ")
        .header("Content-Type", "application/json")
        .body(b"{}".to_vec())
}

async fn body_of(api: &Api, request: Request) -> (u16, Result<String, HttpError>) {
    let mut response = viy_http::send(api, request).await.unwrap();
    let status = response.status;
    let mut all = Vec::new();
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) => all.extend(chunk),
            Ok(None) => return (status, Ok(String::from_utf8(all).unwrap())),
            Err(e) => return (status, Err(e)),
        }
    }
}

#[tokio::test]
async fn the_key_goes_on_each_request_once_read_and_only_to_the_api() {
    let (api, http, reads) = rig(
        vec![
            Reply::answer(200, "data: [DONE]\n\n"),
            Reply::answer(200, "{}"),
        ],
        Ok("ak_secret"),
    );
    let (status, body) = body_of(&api, chat_request()).await;
    assert_eq!((status, body.unwrap().as_str()), (200, "data: [DONE]\n\n"));
    let (status, _) = body_of(&api, Request::new(Method::GET, format!("{BASE}/v1/models"))).await;
    assert_eq!(status, 200);
    let sent = http.sent();
    let auth: Vec<Vec<&str>> = sent
        .iter()
        .map(|r| {
            r.headers
                .iter()
                .filter(|(n, _)| n.eq_ignore_ascii_case("authorization"))
                .map(|(_, v)| v.as_str())
                .collect()
        })
        .collect();
    assert_eq!(auth, [vec!["Bearer ak_secret"], vec!["Bearer ak_secret"]]);
    assert_eq!(reads.load(Ordering::SeqCst), 1);
    // Anywhere else: refused, and nothing sent.
    for elsewhere in [
        "https://example.com/v1/chat/completions".to_string(),
        format!("{BASE}.evil.test/v1/models"),
        format!("{BASE}@evil.test/"),
    ] {
        let (status, body) = body_of(&api, Request::new(Method::GET, elsewhere.clone())).await;
        assert_eq!(status, 404, "{elsewhere}");
        assert!(body.unwrap().contains("not abliteration.ai's API"));
    }
    assert_eq!(http.sent().len(), 2);
}

#[tokio::test]
async fn no_key_says_how_to_give_one_and_sends_nothing() {
    let (api, http, _) = rig(
        Vec::new(),
        Err("the vault has no token named abliteration-me@x.com"),
    );
    let (status, body) = body_of(&api, chat_request()).await;
    assert_eq!(status, 401);
    assert_eq!(
        body.unwrap(),
        "abliteration.ai: no API key (the vault has no token named abliteration-me@x.com): viy \
         profile login abliteration me@x.com gives the profile one"
    );
    assert!(http.sent().is_empty());
}

#[tokio::test]
async fn errors_say_what_happened_and_what_to_do() {
    let error = |kind: &str, code: &str, message: &str| {
        json!({"error": {"type": kind, "code": code, "message": message, "param": null,
                         "request_id": "req_1"}})
        .to_string()
    };
    let cases = [
        (
            Reply::answer(
                401,
                error("auth_error", "invalid_api_key", "Invalid API key"),
            ),
            "abliteration.ai refused the API key (Invalid API key): viy profile login abliteration \
             me@x.com gives the profile a new one [request req_1]",
        ),
        (
            Reply::answer(
                402,
                error(
                    "billing_error",
                    "insufficient_credits",
                    "Insufficient credits",
                ),
            ),
            "abliteration.ai: the balance is used up (Insufficient credits): top it up at \
             https://abliteration.ai/console [request req_1]",
        ),
        (
            Reply::answer(
                403,
                error(
                    "policy_error",
                    "policy_violation",
                    "The request was blocked by a safety policy.",
                ),
            ),
            "abliteration.ai blocked the request by a policy (The request was blocked by a safety \
             policy.) [request req_1]",
        ),
        (
            Reply::Headed {
                status: 429,
                headers: vec![("Retry-After".into(), "7".into())],
                body: vec![Piece::Data(
                    error(
                        "rate_limit_error",
                        "rate_limit_exceeded",
                        "Rate limit exceeded.",
                    )
                    .into_bytes(),
                )],
            },
            "abliteration.ai: too many requests (Rate limit exceeded.); try again in 7 s [request req_1]",
        ),
        (
            Reply::answer(
                400,
                error(
                    "validation_error",
                    "invalid_request",
                    "Images are not supported",
                ),
            ),
            "abliteration.ai turned the request down (Images are not supported) [request req_1]",
        ),
        (
            Reply::answer(502, "<html>bad gateway</html>"),
            "abliteration.ai failed (<html>bad gateway</html>)",
        ),
    ];
    for (reply, said) in cases {
        let (api, _, _) = rig(vec![reply], Ok("ak_x"));
        let (_, body) = body_of(&api, chat_request()).await;
        assert_eq!(body.unwrap(), said);
    }
}

/// kb d212: the chat waits a rate limit out, so its Retry-After stays.
#[tokio::test]
async fn a_rate_limit_keeps_its_retry_after() {
    let limited = |headers: Vec<(String, String)>| Reply::Headed {
        status: 429,
        headers,
        body: vec![Piece::Data(
            json!({"error": {"type": "rate_limit_error", "code": "rate_limit_exceeded",
                             "message": "Rate limit exceeded.", "request_id": "req_1"}})
            .to_string()
            .into_bytes(),
        )],
    };
    let (api, _, _) = rig(
        vec![
            limited(vec![("Retry-After".into(), "13".into())]),
            limited(Vec::new()),
        ],
        Ok("ak_x"),
    );
    let response = viy_http::send(&api, chat_request()).await.unwrap();
    assert_eq!(
        (response.status, response.header("retry-after")),
        (429, Some("13"))
    );
    let response = viy_http::send(&api, chat_request()).await.unwrap();
    assert_eq!(response.header("retry-after"), None);
}

#[tokio::test]
async fn a_refused_key_is_read_again_next_time() {
    let (api, _, reads) = rig(
        vec![
            Reply::answer(
                401,
                r#"{"error": {"type": "auth_error", "message": "Invalid API key"}}"#,
            ),
            Reply::answer(200, "{}"),
        ],
        Ok("ak_x"),
    );
    assert_eq!(body_of(&api, chat_request()).await.0, 401);
    assert_eq!(body_of(&api, chat_request()).await.0, 200);
    assert_eq!(reads.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn an_error_frame_ends_the_reply_with_its_words_after_what_came_before() {
    let text = "data: {\"choices\":[{\"delta\":{\"content\":\"Hi\"}}]}\n\n";
    let frame = "data: {\"error\": {\"type\": \"policy_error\", \"code\": \"policy_violation\", \
                 \"message\": \"Blocked.\"}}\n\n";
    let (api, _, _) = rig(
        vec![Reply::Answer {
            status: 200,
            body: vec![
                Piece::Data(text.as_bytes()[..10].to_vec()),
                Piece::Data(format!("{}{frame}", &text[10..]).into_bytes()),
            ],
        }],
        Ok("ak_x"),
    );
    let mut response = viy_http::send(&api, chat_request()).await.unwrap();
    let mut got = Vec::new();
    let failed = loop {
        match response.chunk().await {
            Ok(Some(chunk)) => got.extend(chunk),
            Ok(None) => break None,
            Err(e) => break Some(e),
        }
    };
    assert_eq!(String::from_utf8(got).unwrap(), text);
    assert_eq!(
        failed,
        Some(HttpError::Network(
            "abliteration.ai blocked the request by a policy (Blocked.)".into()
        ))
    );
    // A frame alone, with no newline at the end.
    let (api, _, _) = rig(
        vec![Reply::answer(
            200,
            r#"data: {"error": {"message": "Upstream failed"}}"#,
        )],
        Ok("ak_x"),
    );
    let (_, body) = body_of(&api, chat_request()).await;
    assert_eq!(
        body,
        Err(HttpError::Network(
            "abliteration.ai failed (Upstream failed)".into()
        ))
    );
}

#[tokio::test]
async fn the_balance_is_the_credits_less_the_usage() {
    let (api, http, _) = rig(
        vec![
            Reply::answer(
                200,
                r#"{"data":{"total_credits":11.0,"total_usage":0.07632}}"#,
            ),
            Reply::answer(
                401,
                r#"{"error": {"type": "auth_error", "message": "Invalid API key"}}"#,
            ),
        ],
        Ok("ak_x"),
    );
    let left = api.balance().await.unwrap();
    assert!((left - 10.92368).abs() < 1e-9, "{left}");
    assert_eq!(http.sent()[0].url, format!("{BASE}/v1/credits"));
    let refused = api.balance().await.unwrap_err();
    assert_eq!(
        (refused.status, refused.message.as_str()),
        (
            401,
            "abliteration.ai refused the API key (Invalid API key): viy profile login \
             abliteration me@x.com gives the profile a new one"
        )
    );
}
