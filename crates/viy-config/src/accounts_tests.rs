use pretty_assertions::assert_eq;
use viy_testkit::scratch::ScratchDir;

use super::*;

fn account(name: &str, backend: Backend, email: &str) -> Account {
    Account {
        name: name.into(),
        backend,
        email: email.into(),
        plan: None,
    }
}

#[test]
fn names_follow_the_backend_and_are_kept_across_loads() {
    let scratch = ScratchDir::new("accounts-names").unwrap();
    let mut accounts = Accounts::load(scratch.path()).unwrap();
    assert!(accounts.all().is_empty());
    assert_eq!(accounts.next_name(Backend::Claude), "claude");
    accounts
        .insert(account("claude", Backend::Claude, "a@x.com"))
        .unwrap();
    assert_eq!(accounts.next_name(Backend::Claude), "claude2");
    assert_eq!(accounts.next_name(Backend::Chatgpt), "chatgpt");
    accounts
        .insert(account("claude2", Backend::Claude, "b@y.com"))
        .unwrap();
    accounts.save().unwrap();
    let again = Accounts::load(scratch.path()).unwrap();
    assert_eq!(again.all(), accounts.all());
    assert!(
        accounts
            .insert(account("claude", Backend::Claude, ""))
            .is_err()
    );
    for bad in ["", "Claude", "pod", "a b", "-x", &"x".repeat(33)] {
        assert!(valid_name(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn a_key_is_a_name_an_email_or_a_backends_default() {
    let scratch = ScratchDir::new("accounts-resolve").unwrap();
    let mut accounts = Accounts::load(scratch.path()).unwrap();
    for a in [
        account("claude", Backend::Claude, "me@x.com"),
        account("claude2", Backend::Claude, "other@y.com"),
        account("chatgpt", Backend::Chatgpt, "me@x.com"),
    ] {
        accounts.insert(a).unwrap();
    }
    let name = |accounts: &Accounts, k: &str| accounts.resolve(k).map(|a| a.name.clone());
    assert_eq!(name(&accounts, "claude2"), Ok("claude2".into()));
    assert_eq!(name(&accounts, "OTHER@y.com"), Ok("claude2".into()));
    // The same email on two backends: name one.
    assert_eq!(
        name(&accounts, "me@x.com"),
        Err("me@x.com is claude and chatgpt: name one".into())
    );
    assert_eq!(
        accounts.default_for(Backend::Claude).unwrap().name,
        "claude"
    );
    assert_eq!(accounts.set_default("claude2"), Ok(Backend::Claude));
    assert_eq!(
        accounts.default_for(Backend::Claude).unwrap().name,
        "claude2"
    );
    assert!(accounts.is_default("claude2") && !accounts.is_default("claude"));
    // An account's own name wins over its backend's default.
    assert_eq!(name(&accounts, "claude"), Ok("claude".into()));
    accounts.remove("claude");
    assert_eq!(name(&accounts, "claude"), Ok("claude2".into()));
    accounts.remove("claude2");
    assert_eq!(
        name(&accounts, "claude"),
        Err("no Claude profile: viy profile add claude <email> signs one in".into())
    );
    assert_eq!(
        name(&accounts, "nobody"),
        Err("no profile nobody (viy profile lists them)".into())
    );
}

#[test]
fn rename_moves_the_home_and_the_default() {
    let scratch = ScratchDir::new("accounts-rename").unwrap();
    let mut accounts = Accounts::load(scratch.path()).unwrap();
    accounts
        .insert(account("chatgpt", Backend::Chatgpt, "me@x.com"))
        .unwrap();
    accounts.set_default("chatgpt").unwrap();
    std::fs::create_dir_all(accounts.home("chatgpt")).unwrap();
    std::fs::write(accounts.home("chatgpt").join("auth.json"), "{}").unwrap();
    accounts.rename("chatgpt", "work").unwrap();
    assert!(accounts.home("work").join("auth.json").exists());
    assert!(!accounts.home("chatgpt").exists());
    assert_eq!(accounts.default_for(Backend::Chatgpt).unwrap().name, "work");
    assert!(accounts.rename("work", "pod").is_err());
    assert!(accounts.rename("nobody", "x").is_err());
}

/// The ChatGPT route's home from before accounts (kb d204) becomes the
/// first ChatGPT account, its sign-in moved with it.
#[test]
fn the_old_codex_home_becomes_the_first_chatgpt_account() {
    let scratch = ScratchDir::new("accounts-legacy").unwrap();
    let legacy = scratch.path().join("codex");
    std::fs::create_dir_all(&legacy).unwrap();
    std::fs::write(legacy.join("auth.json"), "{}").unwrap();
    let accounts = Accounts::load(scratch.path()).unwrap();
    assert_eq!(
        accounts.all(),
        &[account("chatgpt", Backend::Chatgpt, "")][..]
    );
    assert!(accounts.home("chatgpt").join("auth.json").exists());
    assert!(!legacy.exists());
    // Saved, so the next load finds it without moving anything.
    let again = Accounts::load(scratch.path()).unwrap();
    assert_eq!(again.all(), accounts.all());
    // A home never signed in to is left alone.
    let scratch = ScratchDir::new("accounts-legacy-empty").unwrap();
    std::fs::create_dir_all(scratch.path().join("codex")).unwrap();
    assert!(Accounts::load(scratch.path()).unwrap().all().is_empty());
}

#[test]
fn the_label_says_email_and_plan() {
    let mut a = account("claude2", Backend::Claude, "b@y.com");
    assert_eq!(a.label(), "claude2 (b@y.com)");
    a.plan = Some("max".into());
    assert_eq!(a.label(), "claude2 (b@y.com, max)");
    assert_eq!(account("x", Backend::Claude, "").label(), "x");
}
