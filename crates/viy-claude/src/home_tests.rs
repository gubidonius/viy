use std::os::unix::fs::PermissionsExt as _;

use pretty_assertions::assert_eq;
use serde_json::json;
use viy_testkit::scratch::ScratchDir;

use super::*;

#[test]
fn claude_code_gets_the_home_the_switches_and_nothing_that_picks_a_credential() {
    let home = Home::new("/h/claude2", "claude");
    let env = home.env();
    let get = |name: &str| {
        env.iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.to_string_lossy().into_owned())
    };
    assert_eq!(get("CLAUDE_CONFIG_DIR").as_deref(), Some("/h/claude2"));
    assert_eq!(get("HOME").as_deref(), Some("/h/claude2"));
    assert_eq!(get("DISABLE_AUTO_COMPACT").as_deref(), Some("1"));
    assert_eq!(get("MCP_TOOL_TIMEOUT").as_deref(), Some("2147483647"));
    assert_eq!(
        get("CLAUDE_CODE_MCP_TOOL_IDLE_TIMEOUT").as_deref(),
        Some("0")
    );
    let allowed: Vec<&str> = ["PATH", "HOME", "CLAUDE_CONFIG_DIR", "LANG", "NO_COLOR"]
        .into_iter()
        .chain(PASSED_ENV.iter().copied())
        .chain(SWITCHES.iter().map(|(n, _)| *n))
        .collect();
    for (name, _) in &env {
        let name = name.to_string_lossy();
        assert!(allowed.contains(&name.as_ref()), "{name}");
        assert!(!name.starts_with("ANTHROPIC_"), "{name}");
    }
    let cmd = home.command(Path::new("/w"));
    assert_eq!(cmd.as_std().get_current_dir(), Some(Path::new("/w")));
    let status = home.status(Path::new("/w"));
    let args: Vec<_> = status.as_std().get_args().collect();
    assert_eq!(args, ["auth", "status", "--json"]);
}

#[test]
fn only_a_claude_ai_sign_in_counts() {
    let signed = json!({"loggedIn": true, "authMethod": "claude.ai", "email": "me@x.com",
        "subscriptionType": "max", "loginExpiresAt": 1767225600000_u64});
    assert_eq!(
        SignedIn::from_status(&signed),
        Some(SignedIn {
            email: Some("me@x.com".into()),
            plan: Some("max".into()),
            ends: Some("1767225600000".into()),
        })
    );
    // Claude Code 2.1.337 says it as an ISO time; epoch milliseconds read
    // the same.
    let at = |ends: &str| {
        SignedIn {
            email: None,
            plan: None,
            ends: Some(ends.into()),
        }
        .ends_at()
        .map(|t| t.to_rfc3339())
    };
    let iso = Some("2026-01-01T00:00:00+00:00".to_string());
    assert_eq!(at("2026-01-01T00:00:00.000Z"), iso);
    assert_eq!(at("1767225600000"), iso);
    assert_eq!(at("soon"), None);
    for other in [
        json!({"loggedIn": false}),
        json!({"loggedIn": true, "authMethod": "api_key", "email": "me@x.com"}),
        json!({"loggedIn": true, "authMethod": "claude.ai", "apiKeySource": "ANTHROPIC_API_KEY"}),
        json!(null),
    ] {
        assert_eq!(SignedIn::from_status(&other), None, "{other}");
    }
}

#[test]
fn the_run_folder_is_private_and_its_working_folder_empty() {
    let scratch = ScratchDir::new("claude-run").unwrap();
    let run = Run::new(scratch.path().join("terminal-chat"));
    run.prepare().unwrap();
    let mode = std::fs::metadata(&run.dir).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o700);
    std::fs::write(run.work_dir().join("left"), "x").unwrap();
    run.prepare().unwrap();
    assert_eq!(std::fs::read_dir(run.work_dir()).unwrap().count(), 0);
    let dir = run.process_dir(7).unwrap();
    assert!(dir.is_dir());
    assert!(dir.starts_with(&run.dir));
    // A folder others can read is not taken.
    std::fs::set_permissions(&run.dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(run.prepare().is_err());
}
