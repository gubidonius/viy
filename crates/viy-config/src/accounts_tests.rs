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

/// `/backend <backend>` takes the backend's default, `/profile` picks
/// among `on(backend)` (kb d208).
#[test]
fn a_backend_has_its_profiles_and_a_default() {
    let scratch = ScratchDir::new("accounts-default").unwrap();
    let mut accounts = Accounts::load(scratch.path()).unwrap();
    for a in [
        account(Backend::Claude, "me@x.com"),
        account(Backend::Chatgpt, "me@x.com"),
        account(Backend::Claude, "other@y.com"),
    ] {
        accounts.insert(a).unwrap();
    }
    let on = |accounts: &Accounts, b| accounts.on(b).map(Account::id).collect::<Vec<_>>();
    assert_eq!(
        on(&accounts, Backend::Claude),
        ["claude me@x.com", "claude other@y.com"]
    );
    assert_eq!(on(&accounts, Backend::Chatgpt), ["chatgpt me@x.com"]);
    let default = |accounts: &Accounts| accounts.default_for(Backend::Claude).map(Account::id);
    // Its first, until another is made it.
    assert_eq!(default(&accounts), Some("claude me@x.com".into()));
    accounts
        .set_default(Backend::Claude, "OTHER@y.com")
        .unwrap();
    assert_eq!(default(&accounts), Some("claude other@y.com".into()));
    assert!(accounts.is_default(accounts.get(Backend::Claude, "other@y.com").unwrap()));
    assert!(!accounts.is_default(accounts.get(Backend::Claude, "me@x.com").unwrap()));
    assert!(accounts.is_default(accounts.get(Backend::Chatgpt, "me@x.com").unwrap()));
    assert_eq!(
        accounts.set_default(Backend::Chatgpt, "other@y.com"),
        Err("no profile chatgpt other@y.com (viy profile lists them)".into())
    );
    // Removing the default falls back to the first.
    accounts.remove(Backend::Claude, "other@y.com").unwrap();
    assert_eq!(default(&accounts), Some("claude me@x.com".into()));
    accounts.remove(Backend::Claude, "me@x.com").unwrap();
    assert_eq!(default(&accounts), None);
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
