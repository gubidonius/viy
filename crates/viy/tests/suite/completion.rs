use std::fs;
use std::process::Command;

use viy_testkit::scratch::ScratchDir;

#[test]
fn shell_completes_commands_options_and_live_profiles() {
    let home = ScratchDir::new("completion").unwrap();
    let profiles = home.path().join("viy/profiles");
    fs::create_dir_all(&profiles).unwrap();
    let run = |words: &[&str], complete: bool| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_viy"));
        cmd.env("XDG_CONFIG_HOME", home.path())
            .env("XDG_STATE_HOME", home.path().join("state"))
            .current_dir(home.path());
        if complete {
            cmd.env("VIY_SHELL_COMPLETE", "bash")
                .env("_CLAP_COMPLETE_INDEX", words.len().to_string())
                .args(["--", "viy"]);
        }
        let result = cmd.args(words).output().unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        String::from_utf8(result.stdout).unwrap()
    };
    assert_eq!(run(&["pro"], true).trim(), "profile\nprovider");
    assert_eq!(run(&["prov"], true).trim(), "provider");
    assert_eq!(run(&["provider", "neb"], true).trim(), "nebius");
    assert_eq!(run(&["provider", "run"], true).trim(), "runpod");
    assert_eq!(
        run(&["provider", "nebius", "--reg"], true).trim(),
        "--region"
    );
    assert_eq!(
        run(&["provider", "runpod"], false),
        run(&["provider", "use", "runpod"], false)
    );
    assert_eq!(run(&["provider", "use", "neb"], true).trim(), "nebius");
    assert_eq!(
        run(&["provider", "use", "nebius", "--reg"], true).trim(),
        "--region"
    );
    assert_eq!(run(&["boots", "sh"], true).trim(), "show");
    assert!(run(&["model", "fla"], true).is_empty());
    fs::write(profiles.join("flash-next.env"), "").unwrap();
    for action in [
        vec!["model", "fla"],
        vec!["model", "show", "fla"],
        vec!["model", "use", "fla"],
    ] {
        assert_eq!(run(&action, true).trim(), "flash-next");
    }
    assert!(!home.path().join("viy/config").exists());
    assert!(run(&["model", "flash-next"], false).contains("active model profile: flash-next"));
    assert!(run(&["provider", "list"], false).contains("* runpod"));
    assert_eq!(run(&["provider", "show"], false), run(&["provider"], false));
    assert!(run(&["provider", "show", "nebius"], false).contains("nebius · no cached machine"));
}

/// `viy profile` completes its actions, the backends and the profiles'
/// emails (kb d207): a profile is its backend and email, nothing else.
#[test]
fn shell_completes_profile_backends_and_emails() {
    let home = ScratchDir::new("completion-profiles").unwrap();
    let state = home.path().join("state/viy");
    fs::create_dir_all(&state).unwrap();
    let run = |words: &[&str]| {
        let result = Command::new(env!("CARGO_BIN_EXE_viy"))
            .env("XDG_CONFIG_HOME", home.path())
            .env("XDG_STATE_HOME", home.path().join("state"))
            .env("VIY_SHELL_COMPLETE", "bash")
            .env("_CLAP_COMPLETE_INDEX", words.len().to_string())
            .current_dir(home.path())
            .args(["--", "viy"])
            .args(words)
            .output()
            .unwrap();
        assert!(result.status.success());
        String::from_utf8(result.stdout).unwrap().trim().to_string()
    };
    assert!(!run(&["profile", "login", "claude", ""]).contains('@'));
    fs::write(
        state.join("accounts.json"),
        r#"{"accounts": [{"backend": "claude", "email": "me@c.com"},
            {"backend": "chatgpt", "email": "me@c.com"},
            {"backend": "chatgpt", "email": "work@y.com"}]}"#,
    )
    .unwrap();
    assert_eq!(run(&["profile", "re"]), "remove");
    assert_eq!(run(&["profile", "login", "cl"]), "claude");
    assert_eq!(run(&["profile", "default", "c"]), "chatgpt\nclaude");
    assert_eq!(run(&["profile", "login", "claude", "w"]), "work@y.com");
    for action in ["add", "login", "remove", "default"] {
        // The options follow, as for any empty word.
        let said = run(&["profile", action, "chatgpt", ""]);
        let values: Vec<&str> = said.lines().filter(|l| !l.starts_with('-')).collect();
        assert_eq!(values, ["me@c.com", "work@y.com"], "{action}");
    }
}
