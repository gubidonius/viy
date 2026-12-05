use std::os::unix::fs::PermissionsExt as _;

use pretty_assertions::assert_eq;
use viy_testkit::scratch::ScratchDir;

use super::*;

/// A `codex` that writes down its home and arguments, and fails when
/// asked to.
fn fake_codex(dir: &std::path::Path) -> std::path::PathBuf {
    let bin = dir.join("fake-codex");
    std::fs::write(
        &bin,
        "#!/bin/sh\necho \"$CODEX_HOME $*\" >> \"$CODEX_HOME/../called\"\n\
         [ \"$1\" = logout ] && [ -e \"$CODEX_HOME/../fail\" ] && exit 3\nexit 0\n",
    )
    .unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    bin
}

#[test]
fn login_and_logout_are_codexs_in_viys_codex_home() {
    let scratch = ScratchDir::new("login").unwrap();
    let paths = Paths::under(scratch.path().join("home"));
    let mut cfg = Config::defaults();
    cfg.set(
        "CODEX_BIN",
        &fake_codex(scratch.path()).display().to_string(),
    );
    let home = paths.state_dir().join("codex");
    let mut out = Vec::new();
    let args = |device_auth, status| LoginArgs {
        device_auth,
        status,
    };
    cmd_login(&args(false, false), &paths, &cfg, &mut out).unwrap();
    cmd_login(&args(true, false), &paths, &cfg, &mut out).unwrap();
    cmd_login(&args(false, true), &paths, &cfg, &mut out).unwrap();
    // The home is made private, with the route's config.
    assert_eq!(
        std::fs::read_to_string(home.join("config.toml")).unwrap(),
        viy_codex::home::CONFIG
    );
    std::fs::write(home.join("catalog.json"), "{}").unwrap();
    cmd_logout(&paths, &cfg, &mut out).unwrap();
    assert!(!home.join("catalog.json").exists());
    let h = home.display();
    assert_eq!(
        std::fs::read_to_string(paths.state_dir().join("called")).unwrap(),
        format!("{h} login\n{h} login --device-auth\n{h} login status\n{h} logout\n")
    );
    let said = String::from_utf8(out).unwrap();
    assert_eq!(said.matches("/backend chatgpt").count(), 2, "{said}");
    // Codex's failure is viy's exit status; Codex said why.
    std::fs::write(paths.state_dir().join("fail"), "").unwrap();
    let failed = cmd_logout(&paths, &cfg, &mut Vec::new()).unwrap_err();
    assert_eq!((failed.code, failed.message()), (3, None));
}

#[test]
fn a_missing_codex_says_how_to_get_one() {
    let scratch = ScratchDir::new("login-missing").unwrap();
    let paths = Paths::under(scratch.path().join("home"));
    let mut cfg = Config::defaults();
    cfg.set("CODEX_BIN", "/nonexistent/codex");
    let failed = cmd_logout(&paths, &cfg, &mut Vec::new()).unwrap_err();
    let message = failed.message().unwrap();
    assert!(
        message.starts_with("could not start /nonexistent/codex ("),
        "{message}"
    );
    assert!(message.ends_with("); install Codex or set CODEX_BIN"));
}
