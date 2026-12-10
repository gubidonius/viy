use pretty_assertions::assert_eq;
use viy_testkit::scratch::ScratchDir;

use super::*;

#[test]
fn the_home_names_the_vault_entry_and_never_holds_the_key() {
    let dir = ScratchDir::new("abliteration-home").unwrap();
    let home = Home::new(dir.path().join("me@x.com"));
    std::fs::create_dir_all(&home.dir).unwrap();
    assert_eq!(home.vault().unwrap(), None);
    assert!(!home.has_key().unwrap());
    home.set_vault("abliteration-me@x.com").unwrap();
    assert_eq!(
        home.vault().unwrap().as_deref(),
        Some("abliteration-me@x.com")
    );
    assert!(home.has_key().unwrap());
    assert_eq!(
        std::fs::read_to_string(home.key_file()).unwrap(),
        "{\"vault\":\"abliteration-me@x.com\"}\n"
    );
    home.forget_key().unwrap();
    home.forget_key().unwrap();
    assert_eq!(home.vault().unwrap(), None);
    assert!(!home.has_key().unwrap());
    assert_eq!(vault_name(" Me@X.com "), "abliteration-me@x.com");
}

/// kb d213: without tok the home holds the key itself, in a file only the
/// user can read, and gives it without running tok.
#[test]
fn without_tok_the_home_holds_the_key_itself() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = ScratchDir::new("abliteration-held").unwrap();
    let home = Home::new(dir.path().join("me@x.com"));
    std::fs::create_dir_all(&home.dir).unwrap();
    home.set_key("ak_held").unwrap();
    let file = home.key_file();
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "{\"key\":\"ak_held\"}\n"
    );
    assert_eq!(
        std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(home.has_key().unwrap());
    assert_eq!(home.vault().unwrap(), None);
    let no_tok = Tok::with_env([("PATH".into(), "/nonexistent".into())]);
    assert_eq!(home.key(&no_tok), Ok("ak_held".into()));
    // A key given later in the vault replaces the one held.
    home.set_vault("abliteration-me@x.com").unwrap();
    assert!(!std::fs::read_to_string(&file).unwrap().contains("ak_held"));
    assert_eq!(home.key(&no_tok), Err("tok is not installed".into()));
    home.set_key("ak_held").unwrap();
    home.forget_key().unwrap();
    assert!(!file.exists());
    assert_eq!(
        home.key(&no_tok),
        Err("no API key is noted for this profile".into())
    );
}

#[test]
fn a_key_comes_from_the_open_entry_the_home_names() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = ScratchDir::new("abliteration-key").unwrap();
    let bin = dir.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(
        bin.join("tok"),
        "#!/bin/sh\ncase \"$1\" in\n  list) echo 'abliteration-me@x.com   $X   open (no PIN to read)' ;;\n  get) echo ak_test ;;\nesac\n",
    )
    .unwrap();
    std::fs::set_permissions(bin.join("tok"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let tok = Tok::with_env([("PATH".into(), bin.into_os_string())]);
    let home = Home::new(dir.path().join("me@x.com"));
    std::fs::create_dir_all(&home.dir).unwrap();
    assert_eq!(
        home.key(&tok),
        Err("no API key is noted for this profile".into())
    );
    home.set_vault("abliteration-me@x.com").unwrap();
    assert_eq!(home.key(&tok), Ok("ak_test".into()));
    home.set_vault("abliteration-other").unwrap();
    assert_eq!(
        home.key(&tok),
        Err("the vault has no token named abliteration-other".into())
    );
}
