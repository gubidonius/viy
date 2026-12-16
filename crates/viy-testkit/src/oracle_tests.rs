use std::io::Write;

use base64::Engine;
use flate2::Compression;
use flate2::write::GzEncoder;
use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;

use super::*;
use crate::scratch::ScratchDir;

/// A recording of `calls` (function, args, reply) at `path`, as the
/// recorded tests' files are written.
fn write(path: &Path, calls: &[(&str, Value, Value)]) {
    let mut replies: Vec<Value> = Vec::new();
    let mut order = Vec::new();
    let mut check = Vec::new();
    for (func, args, reply) in calls {
        let at = match replies.iter().position(|r| r == reply) {
            Some(at) => at,
            None => {
                replies.push(reply.clone());
                replies.len() - 1
            }
        };
        order.push(at);
        check.push(fingerprint(
            &json!({"fn": func, "args": args, "kwargs": {}}),
        ));
    }
    let doc = json!({
        "replies": replies,
        "order": order,
        "check": base64::engine::general_purpose::STANDARD.encode(check),
    });
    let mut gz = GzEncoder::new(Vec::new(), Compression::best());
    gz.write_all(doc.to_string().as_bytes()).unwrap();
    std::fs::write(path, gz.finish().unwrap()).unwrap();
}

fn two_calls(scratch: &ScratchDir) -> Oracle {
    let path = scratch.path().join("t.json.gz");
    write(
        &path,
        &[
            ("m.f", json!([1]), json!({"ok": [1, 2], "stdout": "hi\n"})),
            (
                "m.g",
                json!(["x"]),
                json!({"raised": {"type": "ValueError", "message": "no"}}),
            ),
        ],
    );
    Oracle::load("t", &path).unwrap()
}

#[test]
fn the_recorded_answers_come_back_in_order() {
    let scratch = ScratchDir::new("oracle-order").unwrap();
    let mut oracle = two_calls(&scratch);
    assert_eq!(
        oracle.call("m.f", json!([1]), json!({})).unwrap(),
        Answer {
            outcome: Outcome::Returned(json!([1, 2])),
            stdout: "hi\n".into(),
            stderr: String::new(),
        }
    );
    assert_eq!(
        oracle.call("m.g", json!(["x"]), json!({})).unwrap().outcome,
        Outcome::Raised {
            kind: "ValueError".into(),
            message: "no".into(),
        }
    );
}

#[test]
fn a_call_other_than_the_recorded_one_fails() {
    let scratch = ScratchDir::new("oracle-other").unwrap();
    let mut oracle = two_calls(&scratch);
    let e = oracle.call("m.f", json!([2]), json!({})).unwrap_err();
    assert!(
        e.to_string()
            .contains("call 1 (m.f) is not the recorded one"),
        "{e}"
    );
    // Not counted: the recording is still at its first call.
    oracle.call("m.f", json!([1]), json!({})).unwrap();
    oracle.call("m.g", json!(["x"]), json!({})).unwrap();
}

#[test]
fn a_call_past_the_recording_fails() {
    let scratch = ScratchDir::new("oracle-past").unwrap();
    let mut oracle = two_calls(&scratch);
    oracle.call("m.f", json!([1]), json!({})).unwrap();
    oracle.call("m.g", json!(["x"]), json!({})).unwrap();
    let e = oracle.call("m.f", json!([1]), json!({})).unwrap_err();
    assert!(
        e.to_string()
            .contains("call 3 of m.f was not recorded (2 were)"),
        "{e}"
    );
}

#[test]
#[should_panic(expected = "the test made 1 of the 2 recorded calls")]
fn a_test_that_stops_early_fails() {
    let scratch = ScratchDir::new("oracle-early").unwrap();
    let mut oracle = two_calls(&scratch);
    oracle.call("m.f", json!([1]), json!({})).unwrap();
}

/// The fingerprint reads object keys in any order alike.
#[test]
fn the_fingerprint_ignores_key_order() {
    let a: Value =
        serde_json::from_str(r#"{"fn":"f","args":[{"a":1,"b":2}],"kwargs":{}}"#).unwrap();
    let b: Value =
        serde_json::from_str(r#"{"kwargs":{},"args":[{"b":2,"a":1}],"fn":"f"}"#).unwrap();
    assert_eq!(fingerprint(&a), fingerprint(&b));
    let c: Value =
        serde_json::from_str(r#"{"fn":"f","args":[{"a":1,"b":3}],"kwargs":{}}"#).unwrap();
    assert_ne!(fingerprint(&a), fingerprint(&c));
}

/// A scratch directory is `{DIR}` in the recording, both ways.
#[test]
fn the_scratch_directory_is_a_placeholder() {
    let scratch = ScratchDir::new("oracle-dir").unwrap();
    let path = scratch.path().join("t.json.gz");
    write(
        &path,
        &[(
            "m.f",
            json!(["{DIR}/ws/a"]),
            json!({"ok": "{DIR}/ws/a is protected"}),
        )],
    );
    let mut oracle = Oracle::load("t", &path).unwrap();
    oracle.dir = Some("/tmp/run-7".into());
    assert_eq!(
        oracle
            .call("m.f", json!(["/tmp/run-7/ws/a"]), json!({}))
            .unwrap()
            .outcome,
        Outcome::Returned(json!("/tmp/run-7/ws/a is protected"))
    );
}

/// Every recording loads: its order and fingerprints agree.
#[test]
fn every_recording_loads() {
    let base = repo_root().join("tests").join("fixtures").join("oracle");
    let mut n = 0;
    for krate in std::fs::read_dir(&base).unwrap() {
        let krate = krate.unwrap().path();
        for f in std::fs::read_dir(&krate).unwrap() {
            let f = f.unwrap().path();
            let name = f.file_name().unwrap().to_str().unwrap();
            let name = name.strip_suffix(".json.gz").unwrap();
            let mut oracle = Oracle::load(name, &f).unwrap();
            assert!(!oracle.order.is_empty(), "{}", f.display());
            // Read, not replayed: not a test that stopped early.
            oracle.next = oracle.order.len();
            n += 1;
        }
    }
    assert!(n >= 38, "{n} recordings");
}
