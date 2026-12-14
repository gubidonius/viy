//! [`Api`]: the chat's requests to abliteration.ai with the profile's key,
//! and its errors in words that say what to do.
//!
//! The key goes only to the API's own address: a request for anywhere
//! else is refused, not sent without it. It is read from the profile's
//! home at the first request, kept in memory while the chat lives, and read again
//! after the API refuses it, so a key replaced with `viy profile login`
//! is taken without a restart.
//!
//! An error before the reply is an HTTP status with the route's words as
//! its body (a 429 keeps its Retry-After header); one in the middle of a
//! streamed reply (abliteration.ai sends it as a `data:` frame with an
//! `error` and no `[DONE]`, kb f224) ends the body with those words, as a
//! lost connection.

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::sync::PoisonError;
use std::time::Duration;

use serde_json::Value;
use viy_http::Body;
use viy_http::BoxFuture;
use viy_http::HttpClient;
use viy_http::HttpError;
use viy_http::Method;
use viy_http::Request;
use viy_http::Response;
use viy_reply::Failure;

use crate::CONSOLE;

/// Reads the profile's key (from its home): blocking, run off the
/// runtime's threads.
pub type KeySource = Arc<dyn Fn() -> Result<String, String> + Send + Sync>;

/// abliteration.ai's API for one profile.
#[derive(Clone)]
pub struct Api {
    inner: Arc<Inner>,
}

struct Inner {
    http: Arc<dyn HttpClient>,
    base: String,
    source: KeySource,
    key: Mutex<Option<String>>,
    /// The command that gives the profile a new key.
    fix: String,
}

impl Api {
    /// The API at `base` (without `/v1`) through `http`, with the key
    /// `source` reads; `fix` is the command that gives the profile a new
    /// one (`viy profile login abliteration me@x.com`).
    pub fn new(
        http: Arc<dyn HttpClient>,
        base: impl Into<String>,
        source: KeySource,
        fix: impl Into<String>,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                http,
                base: base.into().trim_end_matches('/').to_string(),
                source,
                key: Mutex::new(None),
                fix: fix.into(),
            }),
        }
    }

    pub fn base(&self) -> &str {
        &self.inner.base
    }

    /// `GET /v1/models`, as it came: [`crate::parse`] reads it. Not
    /// billed.
    pub async fn models(&self) -> Result<Value, Failure> {
        self.get("/v1/models").await
    }

    /// What is left of the balance, in USD (`GET /v1/credits`, which is
    /// not billed either). A refused key is a [`Failure`] with status 401.
    pub async fn balance(&self) -> Result<f64, Failure> {
        let credits = self.get("/v1/credits").await?;
        let data = &credits["data"];
        match (data["total_credits"].as_f64(), data["total_usage"].as_f64()) {
            (Some(total), Some(used)) => Ok(total - used),
            _ => Err(Failure::new(
                502,
                "abliteration.ai's /v1/credits did not say the balance",
            )),
        }
    }

    /// `GET path` as JSON; an error status keeps its status, with the
    /// route's words. Status 0: no answer.
    async fn get(&self, path: &str) -> Result<Value, Failure> {
        let request = Request::new(Method::GET, format!("{}{path}", self.inner.base))
            .header("Accept", "application/json")
            .timeouts(Duration::from_secs(15), Duration::from_secs(30));
        let unreached = |e: HttpError| Failure::new(0, format!("abliteration.ai: {e}"));
        let response = viy_http::send(self, request).await.map_err(unreached)?;
        let status = response.status;
        let bytes = response.bytes().await.map_err(unreached)?;
        if status != 200 {
            // Already the route's words.
            return Err(Failure::new(
                status,
                String::from_utf8_lossy(&bytes).into_owned(),
            ));
        }
        serde_json::from_slice(&bytes)
            .map_err(|e| Failure::new(502, format!("abliteration.ai's {path}: {e}")))
    }

    /// The key, read once (two requests at once may both read it).
    async fn key(&self) -> Result<String, Failure> {
        if let Some(key) = lock(&self.inner.key).as_ref() {
            return Ok(key.clone());
        }
        let source = Arc::clone(&self.inner.source);
        let read = tokio::task::spawn_blocking(move || source())
            .await
            .unwrap_or_else(|e| Err(e.to_string()));
        match read {
            Ok(value) => {
                *lock(&self.inner.key) = Some(value.clone());
                Ok(value)
            }
            Err(why) => Err(Failure::new(
                401,
                format!(
                    "abliteration.ai: no API key ({why}): {} gives the profile one",
                    self.inner.fix
                ),
            )),
        }
    }

    async fn handle(&self, mut request: Request) -> Result<Response, HttpError> {
        let ours = request
            .url
            .strip_prefix(self.inner.base.as_str())
            .is_some_and(|rest| rest.starts_with('/'));
        if !ours {
            return Failure::new(404, format!("{}: not abliteration.ai's API", request.url))
                .response();
        }
        let key = match self.key().await {
            Ok(key) => key,
            Err(failure) => return failure.response(),
        };
        request
            .headers
            .retain(|(name, _)| !name.eq_ignore_ascii_case("authorization"));
        request
            .headers
            .push(("Authorization".into(), format!("Bearer {key}")));
        let mut response = self.inner.http.request(request).await?;
        if response.status == 200 {
            let headers = response.headers().to_vec();
            return Ok(Response::new(
                200,
                Watch {
                    response,
                    line: Vec::new(),
                    failed: None,
                    fix: self.inner.fix.clone(),
                },
            )
            .with_headers(headers));
        }
        let status = response.status;
        let retry = response.header("retry-after").map(str::to_string);
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            body.extend(chunk);
        }
        if status == 401 {
            // Read again next time: the profile may have a new key by then.
            *lock(&self.inner.key) = None;
        }
        let error: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
        let message = error["error"]["message"]
            .as_str()
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .map_or_else(
                || String::from_utf8_lossy(&body).chars().take(300).collect(),
                str::to_string,
            );
        let failed = Failure::new(
            status,
            words(
                Some(status),
                &error["error"],
                &message,
                retry.as_deref(),
                &self.inner.fix,
            ),
        )
        .response();
        // A rate limit keeps the API's Retry-After: the chat waits it out
        // and sends the request again (kb d212).
        match retry.filter(|_| status == 429) {
            Some(after) => failed.map(|r| r.with_headers([("retry-after", after)])),
            None => failed,
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl HttpClient for Api {
    fn request(&self, request: Request) -> BoxFuture<'_, Result<Response, HttpError>> {
        Box::pin(self.handle(request))
    }
}

/// What an error means and what to do, from its status (when it came as
/// one) and the API's `error` object (`type`, `code`, `request_id`).
fn words(
    status: Option<u16>,
    error: &Value,
    message: &str,
    retry: Option<&str>,
    fix: &str,
) -> String {
    let kind = error["type"].as_str().unwrap_or_default();
    let said = match (status, kind) {
        (Some(401), _) | (_, "auth_error") => {
            format!(
                "abliteration.ai refused the API key ({message}): {fix} gives the profile a new one"
            )
        }
        (Some(402), _) | (_, "billing_error") => {
            format!("abliteration.ai: the balance is used up ({message}): top it up at {CONSOLE}")
        }
        (_, "policy_error") => {
            format!("abliteration.ai blocked the request by a policy ({message})")
        }
        (Some(403), _) | (_, "permission_error") => {
            format!("abliteration.ai: the API key may not do this ({message})")
        }
        (Some(429), _) | (_, "rate_limit_error") => {
            let when = match retry.map(str::trim) {
                Some(s) if !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) => {
                    format!("in {s} s")
                }
                Some(s) if !s.is_empty() => format!("after {s}"),
                _ => "shortly".into(),
            };
            format!("abliteration.ai: too many requests ({message}); try again {when}")
        }
        (Some(400 | 404 | 413 | 422), _)
        | (_, "validation_error" | "media_error" | "not_found_error") => {
            format!("abliteration.ai turned the request down ({message})")
        }
        _ => format!("abliteration.ai failed ({message})"),
    };
    match error["request_id"].as_str().filter(|id| !id.is_empty()) {
        Some(id) => format!("{said} [request {id}]"),
        None => said,
    }
}

/// A reply passed on as it comes, but for an error frame, which ends it
/// with the route's words.
struct Watch {
    response: Response,
    /// The line being read, up to its first bytes: enough to tell a frame.
    line: Vec<u8>,
    /// An error frame met after text that still had to be passed on.
    failed: Option<String>,
    fix: String,
}

/// How much of a line is kept to tell an error frame by.
const LINE_HEAD: usize = 4096;

impl Watch {
    /// The words of an error frame `line` is, if it is one.
    fn error_in(&self, line: &[u8]) -> Option<String> {
        let data = line.strip_prefix(b"data:")?;
        let frame: Value = serde_json::from_slice(data.trim_ascii()).ok()?;
        let error = frame.get("error")?;
        if frame.get("choices").is_some() {
            return None;
        }
        let message = error["message"]
            .as_str()
            .or(error.as_str())
            .unwrap_or("the reply stopped")
            .trim()
            .to_string();
        Some(words(None, error, &message, None, &self.fix))
    }

    async fn next(&mut self) -> Result<Option<Vec<u8>>, HttpError> {
        if let Some(why) = self.failed.take() {
            return Err(HttpError::Network(why));
        }
        let Some(chunk) = self.response.chunk().await? else {
            let last = std::mem::take(&mut self.line);
            return match self.error_in(&last) {
                Some(why) => Err(HttpError::Network(why)),
                None => Ok(None),
            };
        };
        // Where the line being read began in this chunk (0: before it).
        let mut start = 0;
        for (at, byte) in chunk.iter().enumerate() {
            if *byte != b'\n' {
                if self.line.len() < LINE_HEAD {
                    self.line.push(*byte);
                }
                continue;
            }
            let line = std::mem::take(&mut self.line);
            if let Some(why) = self.error_in(&line) {
                // What came before the frame's line still goes on.
                if start == 0 {
                    return Err(HttpError::Network(why));
                }
                self.failed = Some(why);
                return Ok(Some(chunk[..start].to_vec()));
            }
            start = at + 1;
        }
        Ok(Some(chunk))
    }
}

impl Body for Watch {
    fn chunk(&mut self) -> BoxFuture<'_, Result<Option<Vec<u8>>, HttpError>> {
        Box::pin(self.next())
    }
}

#[cfg(test)]
#[path = "api_tests.rs"]
mod tests;
