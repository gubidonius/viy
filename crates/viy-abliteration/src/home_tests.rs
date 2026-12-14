use std::os::unix::fs::PermissionsExt as _;

use pretty_assertions::assert_eq;
use viy_testkit::scratch::ScratchDir;

use super::*;

/// kb d213, d215: the home holds the key itself, in a file only the user
/// can read.
#[test]
fn the_home_holds_the_key_owner_only_and_forgets_it() {
    let dir = ScratchDir::new("abliteration-held").unwrap();
    let home = Home::new(dir.path().join("me@x.com"));
    std::fs::create_dir_all(&home.dir).unwrap();
    assert!(!home.has_key().unwrap());
    assert_eq!(
        home.key(),
        Err("none is kept in the profile's folder".into())
    );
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
    assert_eq!(home.key(), Ok("ak_held".into()));
    home.set_key("ak_next").unwrap();
    assert_eq!(home.key(), Ok("ak_next".into()));
    home.forget_key().unwrap();
    home.forget_key().unwrap();
    assert!(!file.exists());
    assert!(!home.has_key().unwrap());
    assert_eq!(
        home.key(),
        Err("none is kept in the profile's folder".into())
    );
}

/// A home from before kb d215 that named a tok entry has no key: the
/// profile asks for one again (`viy profile login abliteration <email>`).
#[test]
fn a_home_that_named_a_vault_entry_has_no_key() {
    let dir = ScratchDir::new("abliteration-vault").unwrap();
    let home = Home::new(dir.path().join("me@x.com"));
    std::fs::create_dir_all(&home.dir).unwrap();
    std::fs::write(home.key_file(), "{\"vault\":\"abliteration-me@x.com\"}\n").unwrap();
    assert!(!home.has_key().unwrap());
    assert_eq!(
        home.key(),
        Err("none is kept in the profile's folder".into())
    );
}
