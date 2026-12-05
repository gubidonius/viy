use pretty_assertions::assert_eq;
use viy_testkit::scratch::ScratchDir;

use super::*;

/// Firefox's entry as the snap installs it, cut down.
const FIREFOX: &str = "[Desktop Entry]\nVersion=1.0\nName=Firefox Web Browser\nName[de]=Firefox\n\
    Exec=/snap/bin/firefox %u\n\n[Desktop Action new-window]\nName=Open a New Window\n\
    Exec=/snap/bin/firefox --new-window %u\n\n[Desktop Action new-private-window]\n\
    Name=Open a New Private Window\nExec=/snap/bin/firefox --private-window %u\n";

#[test]
fn the_private_window_is_the_entrys_own_action() {
    let browser = PrivateBrowser::from_entry(FIREFOX).unwrap();
    assert_eq!(browser.name, "Firefox Web Browser");
    assert_eq!(
        browser.exec,
        ["/snap/bin/firefox", "--private-window", "%u"]
    );
    // A browser without one has none.
    assert_eq!(
        PrivateBrowser::from_entry("[Desktop Entry]\nName=Plain\nExec=plain %u\n"),
        None
    );
    let chrome = "[Desktop Entry]\nName=Google Chrome\nExec=/usr/bin/google-chrome-stable %U\n\
        [Desktop Action new-private-window]\nName=New Incognito Window\n\
        Exec=/usr/bin/google-chrome-stable --incognito\n";
    assert_eq!(
        PrivateBrowser::from_entry(chrome).unwrap().exec,
        ["/usr/bin/google-chrome-stable", "--incognito"]
    );
}

#[test]
fn the_entry_is_found_in_the_first_folder_that_has_it() {
    let scratch = ScratchDir::new("browser-find").unwrap();
    let (a, b) = (scratch.path().join("a"), scratch.path().join("b"));
    std::fs::create_dir_all(&a).unwrap();
    std::fs::create_dir_all(&b).unwrap();
    std::fs::write(b.join("firefox_firefox.desktop"), FIREFOX).unwrap();
    let found = PrivateBrowser::find("firefox_firefox.desktop", &[a, b]).unwrap();
    assert_eq!(found.name, "Firefox Web Browser");
}

#[test]
fn exec_words_keep_quoted_spaces() {
    assert_eq!(
        split_exec(r#"env "A=b c" /opt/my\ browser --x "say \"hi\"" %u"#),
        [
            "env",
            "A=b c",
            "/opt/my\\",
            "browser",
            "--x",
            "say \"hi\"",
            "%u"
        ]
    );
}

/// The opener runs the action with the page it is given, and nothing of
/// the page reaches the shell as code.
#[test]
fn the_opener_runs_the_action_on_the_page() {
    use std::os::unix::fs::PermissionsExt as _;
    let scratch = ScratchDir::new("browser-opener").unwrap();
    let log = scratch.path().join("log");
    let fake = scratch.path().join("fake browser");
    std::fs::write(
        &fake,
        format!(
            "#!/bin/sh\nfor a in \"$@\"; do echo \"[$a]\"; done > '{}'\n",
            log.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    let browser = PrivateBrowser {
        name: "Fake".into(),
        exec: vec![
            fake.display().to_string(),
            "--private-window".into(),
            "%u".into(),
            "%i".into(),
        ],
    };
    let opener = browser.opener(scratch.path()).unwrap();
    let mode = std::fs::metadata(&opener).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o700);
    let page = "https://claude.ai/oauth/authorize?a=1&b='$(touch x)'";
    let status = std::process::Command::new(&opener)
        .arg(page)
        .status()
        .unwrap();
    assert!(status.success());
    assert_eq!(
        std::fs::read_to_string(&log).unwrap(),
        format!("[--private-window]\n[{page}]\n")
    );
    assert!(!scratch.path().join("x").exists());
    // Written again over an old one.
    assert_eq!(browser.opener(scratch.path()).unwrap(), opener);
}
