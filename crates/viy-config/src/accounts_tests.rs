use pretty_assertions::assert_eq;
use viy_testkit::scratch::ScratchDir;

use super::*;

fn account(backend: Backend, email: &str) -> Account {
    Account {
        backend,
        email: email.into(),
        plan: None,
    }
}

#[test]
fn an_account_is_its_backend_and_email_kept_across_loads() {
    let scratch = ScratchDir::new("accounts-ids").unwrap();
    let mut accounts = Accounts::load(scratch.path()).unwrap();
    assert!(accounts.all().is_empty());
    accounts
        .insert(account(Backend::Claude, "Me@X.com"))
        .unwrap();
    // The same email on another backend is another account.
    accounts
        .insert(account(Backend::Chatgpt, "me@x.com"))
        .unwrap();
    assert_eq!(
        accounts.insert(account(Backend::Claude, "ME@x.com")),
        Err("there is a profile claude me@x.com already".into())
    );
    accounts.save().unwrap();
    let again = Accounts::load(scratch.path()).unwrap();
    assert_eq!(again.all(), accounts.all());
    let claude = again.get(Backend::Claude, "me@X.COM").unwrap();
    assert_eq!(claude.id(), "claude me@x.com");
    assert_eq!(
        again.home(claude),
        scratch.path().join("accounts/claude/me@x.com")
    );
}

#[test]
fn only_an_email_names_an_account() {
    for good in ["me@x.com", "first.last+tag@mail.example.org", "a_b@x-y.io"] {
        assert_eq!(valid_email(good), Ok(good.to_string()));
    }
    assert_eq!(valid_email(" Me@X.com "), Ok("me@x.com".into()));
    for bad in [
        "",
        "me",
        "@x.com",
        "me@",
        "a@b@c",
        "me@x/../y",
        "../x@y",
        ".x@y",
        "-x@y",
        "me @x.com",
        "me@-x",
        &format!("{}@x.com", "a".repeat(260)),
    ] {
        assert!(valid_email(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn backend_takes_a_backend_its_email_or_an_email_only_one_has() {
    let scratch = ScratchDir::new("accounts-resolve").unwrap();
    let mut accounts = Accounts::load(scratch.path()).unwrap();
    for a in [
        account(Backend::Claude, "me@x.com"),
        account(Backend::Claude, "other@y.com"),
        account(Backend::Chatgpt, "me@x.com"),
    ] {
        accounts.insert(a).unwrap();
    }
    let id = |accounts: &Accounts, words: &str| accounts.resolve(words).map(Account::id);
    assert_eq!(
        id(&accounts, "claude other@y.com"),
        Ok("claude other@y.com".into())
    );
    assert_eq!(
        id(&accounts, "CLAUDE OTHER@y.com"),
        Ok("claude other@y.com".into())
    );
    assert_eq!(
        id(&accounts, "other@y.com"),
        Ok("claude other@y.com".into())
    );
    assert_eq!(
        id(&accounts, "chatgpt me@x.com"),
        Ok("chatgpt me@x.com".into())
    );
    // The same email on two backends: say which.
    assert_eq!(
        id(&accounts, "me@x.com"),
        Err("me@x.com is claude me@x.com and chatgpt me@x.com: say which".into())
    );
    assert_eq!(
        id(&accounts, "chatgpt other@y.com"),
        Err("no profile chatgpt other@y.com (viy profile lists them)".into())
    );
    assert_eq!(
        id(&accounts, "gemini me@x.com"),
        Err("gemini: chatgpt or claude".into())
    );
    // A backend alone is its default: its first, until another is made it.
    assert_eq!(id(&accounts, "claude"), Ok("claude me@x.com".into()));
    accounts
        .set_default(Backend::Claude, "OTHER@y.com")
        .unwrap();
    assert_eq!(id(&accounts, "claude"), Ok("claude other@y.com".into()));
    assert!(accounts.is_default(accounts.get(Backend::Claude, "other@y.com").unwrap()));
    assert!(!accounts.is_default(accounts.get(Backend::Claude, "me@x.com").unwrap()));
    assert!(accounts.is_default(accounts.get(Backend::Chatgpt, "me@x.com").unwrap()));
    assert!(
        accounts
            .set_default(Backend::Chatgpt, "other@y.com")
            .is_err()
    );
    // Removing the default falls back to the first.
    accounts.remove(Backend::Claude, "other@y.com").unwrap();
    assert_eq!(id(&accounts, "claude"), Ok("claude me@x.com".into()));
    accounts.remove(Backend::Claude, "me@x.com").unwrap();
    assert_eq!(
        id(&accounts, "claude"),
        Err("no Claude profile: viy profile add claude <email> signs one in".into())
    );
    assert_eq!(
        id(&accounts, "nobody"),
        Err("no profile nobody (viy profile lists them)".into())
    );
    assert_eq!(
        id(&accounts, "a b c"),
        Err("a profile is <backend> <email>: viy profile lists them".into())
    );
}

#[test]
fn the_plan_is_noted_at_sign_in() {
    let scratch = ScratchDir::new("accounts-plan").unwrap();
    let mut accounts = Accounts::load(scratch.path()).unwrap();
    accounts
        .insert(account(Backend::Claude, "me@x.com"))
        .unwrap();
    accounts.update(Backend::Claude, "ME@x.com", Some("max".into()));
    assert_eq!(
        accounts
            .get(Backend::Claude, "me@x.com")
            .unwrap()
            .plan
            .as_deref(),
        Some("max")
    );
}

/// A list from before accounts were known by their email is refused, not
/// misread.
#[test]
fn a_list_with_names_is_refused() {
    let scratch = ScratchDir::new("accounts-names").unwrap();
    std::fs::write(
        Accounts::file(scratch.path()),
        r#"{"accounts": [{"name": "claude", "backend": "claude", "email": "me@x.com"}]}"#,
    )
    .unwrap();
    let err = Accounts::load(scratch.path()).unwrap_err();
    assert!(err.to_string().contains("unknown field `name`"), "{err}");
}
