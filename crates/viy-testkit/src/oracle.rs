//! The recorded oracle answers: what the Python tool viy replaced returned for
//! each call a test made of it, kept in
//! `tests/fixtures/oracle/<crate>/<test>.json.gz` (kb d226). A test makes the
//! same calls in the same order as when they were recorded (its inputs come
//! from [`crate::fuzz::Gen`] at a fixed seed) and gets the recorded answer to
//! each. A one-byte fingerprint of every call checks that the test still makes
//! the recorded calls; when it does not, the recording no longer applies and
//! the call fails.
//!
//! Values are JSON as the Python side wrote them: tuples, bytes and paths
//! tagged (`{"$tuple": [...]}`, `{"$bytes": "<base64>"}`, `{"$path": "..."}`)
//! and anything else as `{"$repr": "..."}`.

use std::io;
use std::io::BufReader;
use std::path::Path;
use std::path::PathBuf;

use base64::Engine;
use flate2::read::GzDecoder;
use serde_json::Value;
use serde_json::json;

use crate::repo::repo_root;

/// What the Python function did.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    /// It returned this value.
    Returned(Value),
    /// It raised; `kind` is the exception's class name (`SystemExit` included,
    /// which the Python tool used for error messages).
    Raised { kind: String, message: String },
}

impl Outcome {
    /// With viy's names where rpctl names itself in what the model sees
    /// ([`crate::rp_names`]; flags F21, kb d131).
    pub fn to_viy(self) -> Self {
        match self {
            Self::Returned(v) => Self::Returned(crate::rp_names::answer_to_viy(&v)),
            Self::Raised { kind, message } => Self::Raised {
                kind,
                message: crate::rp_names::to_viy(&message),
            },
        }
    }
}

/// One call's result, with whatever the function printed.
#[derive(Debug, Clone, PartialEq)]
pub struct Answer {
    pub outcome: Outcome,
    pub stdout: String,
    pub stderr: String,
}

/// The recorded answers of one test.
pub struct Oracle {
    name: String,
    /// The test's scratch directory, written `{DIR}` in the recording.
    dir: Option<String>,
    /// Each distinct reply once; `order` says which one each call gets.
    replies: Vec<Value>,
    order: Vec<usize>,
    /// One fingerprint byte per call ([`fingerprint`]).
    check: Vec<u8>,
    next: usize,
}

/// Placeholder for [`Oracle::recorded_in`]'s directory.
const DIR: &str = "{DIR}";

impl Oracle {
    /// The recording called `name`: `<crate>/<test>`, the test named by its
    /// module path without `tests`, as `viy-tools/netguard.parse_matches_rpctl`.
    pub fn recorded(name: &str) -> io::Result<Self> {
        Self::load(name, &file(name))
    }

    fn load(name: &str, path: &Path) -> io::Result<Self> {
        let open = std::fs::File::open(path)
            .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", path.display())))?;
        let doc: Value = serde_json::from_reader(BufReader::new(GzDecoder::new(open)))
            .map_err(|e| io::Error::other(format!("{}: {e}", path.display())))?;
        let bad = |what: &str| io::Error::other(format!("{}: no {what}", path.display()));
        let replies = match doc.get("replies") {
            Some(Value::Array(r)) => r.clone(),
            _ => return Err(bad("replies")),
        };
        let order = doc
            .get("order")
            .and_then(Value::as_array)
            .ok_or_else(|| bad("order"))?
            .iter()
            .map(|n| {
                n.as_u64()
                    .and_then(|n| usize::try_from(n).ok())
                    .filter(|&n| n < replies.len())
                    .ok_or_else(|| bad("valid order"))
            })
            .collect::<io::Result<Vec<_>>>()?;
        let check = doc
            .get("check")
            .and_then(Value::as_str)
            .and_then(|s| base64::engine::general_purpose::STANDARD.decode(s).ok())
            .filter(|c| c.len() == order.len())
            .ok_or_else(|| bad("check"))?;
        Ok(Self {
            name: name.to_string(),
            dir: None,
            replies,
            order,
            check,
            next: 0,
        })
    }

    /// [`Self::recorded`], for a test whose calls name its scratch
    /// directory `dir`, which differs on every run.
    pub fn recorded_in(name: &str, dir: &Path) -> io::Result<Self> {
        let mut oracle = Self::recorded(name)?;
        oracle.dir = Some(dir.to_string_lossy().into_owned());
        Ok(oracle)
    }

    /// The recorded answer to calling `func` with positional `args` (a JSON
    /// array) and keyword `kwargs` (a JSON object).
    pub fn call(&mut self, func: &str, args: Value, kwargs: Value) -> io::Result<Answer> {
        let req = json!({"fn": func, "args": args, "kwargs": kwargs});
        let req = self.dir_out(req);
        let print = fingerprint(&req);
        let at = self.next;
        let Some(&reply) = self.order.get(at) else {
            return Err(io::Error::other(format!(
                "{}: call {} of {func} was not recorded ({} were): the test's calls \
                 changed, so its recording no longer applies",
                self.name,
                at + 1,
                self.order.len()
            )));
        };
        if self.check[at] != print {
            return Err(io::Error::other(format!(
                "{}: call {} ({func}) is not the recorded one: the test's calls \
                 changed, so its recording no longer applies",
                self.name,
                at + 1
            )));
        }
        self.next += 1;
        answer(func, &self.dir_in(self.replies[reply].clone()))
    }

    /// `v` with the scratch directory written as [`DIR`].
    fn dir_out(&self, v: Value) -> Value {
        replace_dir(v, &self.dir, false)
    }

    /// `v` with [`DIR`] read as the scratch directory.
    fn dir_in(&self, v: Value) -> Value {
        replace_dir(v, &self.dir, true)
    }
}

impl Drop for Oracle {
    fn drop(&mut self) {
        if !std::thread::panicking() && self.next != self.order.len() {
            panic!(
                "{}: the test made {} of the {} recorded calls: its calls changed, so \
                 its recording no longer applies",
                self.name,
                self.next,
                self.order.len()
            );
        }
    }
}

fn file(name: &str) -> PathBuf {
    repo_root()
        .join("tests")
        .join("fixtures")
        .join("oracle")
        .join(format!("{name}.json.gz"))
}

/// `v` with `dir` written as [`DIR`], or with [`DIR`] read as `dir`.
fn replace_dir(v: Value, dir: &Option<String>, inward: bool) -> Value {
    match dir {
        Some(dir) if inward => replace(v, DIR, dir),
        Some(dir) => replace(v, dir, DIR),
        None => v,
    }
}

/// The reply's answer, as the Python side wrote it.
fn answer(func: &str, reply: &Value) -> io::Result<Answer> {
    let text = |key: &str| {
        reply
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    let outcome = if let Some(value) = reply.get("ok") {
        Outcome::Returned(value.clone())
    } else if let Some(raised) = reply.get("raised") {
        let field = |key: &str| {
            raised
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        };
        Outcome::Raised {
            kind: field("type"),
            message: field("message"),
        }
    } else {
        return Err(io::Error::other(format!(
            "{func}: unexpected reply {reply}"
        )));
    };
    Ok(Answer {
        outcome,
        stdout: text("stdout"),
        stderr: text("stderr"),
    })
}

/// One byte of FNV-1a over the call with its object keys sorted, so the
/// byte does not depend on serde_json's key order.
fn fingerprint(req: &Value) -> u8 {
    fn sorted(v: &Value) -> Value {
        match v {
            Value::Object(m) => {
                let mut keys: Vec<&String> = m.keys().collect();
                keys.sort();
                Value::Object(
                    keys.into_iter()
                        .map(|k| (k.clone(), sorted(&m[k])))
                        .collect(),
                )
            }
            Value::Array(a) => Value::Array(a.iter().map(sorted).collect()),
            other => other.clone(),
        }
    }
    let hash = sorted(req)
        .to_string()
        .bytes()
        .fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3)
        });
    hash.to_le_bytes().iter().fold(0, |a, b| a ^ b)
}

/// `v` with `from` replaced by `to` in every string and object key.
fn replace(v: Value, from: &str, to: &str) -> Value {
    match v {
        Value::String(s) => Value::String(s.replace(from, to)),
        Value::Array(a) => Value::Array(a.into_iter().map(|x| replace(x, from, to)).collect()),
        Value::Object(m) => Value::Object(
            m.into_iter()
                .map(|(k, x)| (k.replace(from, to), replace(x, from, to)))
                .collect(),
        ),
        other => other,
    }
}

/// A Python tuple, as the Python side tagged it.
pub fn tuple(items: Vec<Value>) -> Value {
    json!({ "$tuple": items })
}

#[cfg(test)]
#[path = "oracle_tests.rs"]
mod tests;
