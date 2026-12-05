use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt as _;
use std::path::PathBuf;
use std::sync::Mutex;

use pretty_assertions::assert_eq;
use viy_testkit::scratch::ScratchDir;

use super::*;

/// Sign-ins that succeed as the email asked for, unless told to sign in
/// as someone else; writes down what was run where.
#[derive(Default)]
struct Fake {
    calls: Mutex<Vec<String>>,
    who: Mutex<HashMap<PathBuf, Whoami>>,
    /// The next sign-in ends up as this instead.
    next: Mutex<Option<Option<Whoami>>>,
}

fn as_email(email: &str, plan: &str) -> Whoami {
    Whoami {
        email: Some(email.into()),
        plan: Some(plan.into()),
        ends: None,
        renew: false,
    }
}

impl Fake {
    fn calls(&self) -> Vec<String> {
        std::mem::take(&mut *self.calls.lock().unwrap())
    }
    fn set(&self, home: PathBuf, who: Whoami) {
        self.who.lock().unwrap().insert(home, who);
    }
}

fn leaf(home: &Path) -> String {
    home.file_name().unwrap().to_string_lossy().into_owned()
}

impl Programs for Fake {
    fn login(
        &self,
        backend: Backend,
        home: &Path,
        email: &str,
        device_auth: bool,
    ) -> Result<(), Failure> {
        assert!(home.is_dir(), "the home exists before the sign-in");
        self.calls.lock().unwrap().push(format!(
            "login {} {} {email}{}",
            backend.name(),
            leaf(home),
            if device_auth { " --device-auth" } else { "" }
        ));
        let who = self
            .next
            .lock()
            .unwrap()
            .take()
            .unwrap_or_else(|| Some(as_email(email, "plus")));
        let mut map = self.who.lock().unwrap();
        match who {
            Some(w) => {
                map.insert(home.to_path_buf(), w);
            }
            None => {
                map.remove(home);
            }
        }
        Ok(())
    }

    fn logout(&self, backend: Backend, home: &Path) -> Result<(), Failure> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("logout {} {}", backend.name(), leaf(home)));
        self.who.lock().unwrap().remove(home);
        Ok(())
    }

    fn whoami(&self, _: Backend, home: &Path) -> Result<Option<Whoami>, String> {
        Ok(self.who.lock().unwrap().get(home).cloned())
    }
}

fn act(action: Option<ProfileAction>, state: &Path, fake: &Fake) -> Result<String, Failure> {
    let mut out = Vec::new();
    run(&ProfileArgs { action }, state, fake, &mut out)?;
    Ok(String::from_utf8(out).unwrap())
}

fn add(backend: &str, email: &str) -> Option<ProfileAction> {
    Some(ProfileAction::Add {
        backend: backend.into(),
        email: email.into(),
        name: None,
        device_auth: false,
    })
}

#[test]
fn add_signs_in_once_and_again_only_when_needed() {
    let scratch = ScratchDir::new("profile-add").unwrap();
    let state = scratch.path();
    let fake = Fake::default();
    let said = act(add("chatgpt", "me@x.com"), state, &fake).unwrap();
    assert_eq!(
        said,
        "chatgpt: signed in as me@x.com: /backend chatgpt in a chat sends its turns there\n"
    );
    assert_eq!(fake.calls(), ["login chatgpt chatgpt me@x.com"]);
    let accounts = load(state).unwrap();
    assert_eq!(
        accounts.all(),
        &[Account {
            name: "chatgpt".into(),
            backend: Backend::Chatgpt,
            email: "me@x.com".into(),
            plan: Some("plus".into()),
        }][..]
    );
    let home = accounts.home("chatgpt");
    let mode = std::fs::metadata(&home).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o700);
    // Signed in: nothing to do.
    let said = act(add("chatgpt", "ME@x.com"), state, &fake).unwrap();
    assert_eq!(said, "chatgpt is signed in as me@x.com\n");
    assert!(fake.calls().is_empty());
    // Ending soon: signed in again, in the same home.
    fake.set(
        home,
        Whoami {
            renew: true,
            ..as_email("me@x.com", "plus")
        },
    );
    act(add("chatgpt", "me@x.com"), state, &fake).unwrap();
    assert_eq!(fake.calls(), ["login chatgpt chatgpt me@x.com"]);
    // A second account gets the next name.
    act(add("chatgpt", "work@y.com"), state, &fake).unwrap();
    assert_eq!(fake.calls(), ["login chatgpt chatgpt2 work@y.com"]);
}

#[test]
fn a_sign_in_as_someone_else_is_undone() {
    let scratch = ScratchDir::new("profile-mismatch").unwrap();
    let state = scratch.path();
    let fake = Fake::default();
    *fake.next.lock().unwrap() = Some(Some(as_email("other@z.com", "pro")));
    let failed = act(add("chatgpt", "me@x.com"), state, &fake).unwrap_err();
    assert_eq!(
        failed.message(),
        Some(
            "you signed in as other@z.com, not me@x.com: signed out again \
             (viy profile add chatgpt other@z.com adds that account)"
        )
    );
    assert_eq!(
        fake.calls(),
        ["login chatgpt chatgpt me@x.com", "logout chatgpt chatgpt"]
    );
    let accounts = load(state).unwrap();
    assert!(accounts.all().is_empty());
    assert!(!accounts.home("chatgpt").exists());
    // A sign-in left unfinished adds nothing either.
    *fake.next.lock().unwrap() = Some(None);
    let failed = act(add("chatgpt", "me@x.com"), state, &fake).unwrap_err();
    assert_eq!(
        failed.message(),
        Some("the sign-in did not finish: nothing was added")
    );
    assert!(load(state).unwrap().all().is_empty());
    assert!(
        act(add("chatgpt", "not-an-email"), state, &fake)
            .unwrap_err()
            .message()
            .unwrap()
            .contains("an email")
    );
}

#[test]
fn list_remove_rename_and_default() {
    let scratch = ScratchDir::new("profile-list").unwrap();
    let state = scratch.path();
    let fake = Fake::default();
    assert!(
        act(None, state, &fake)
            .unwrap()
            .starts_with("no profiles: viy profile add chatgpt <email>")
    );
    act(add("chatgpt", "me@x.com"), state, &fake).unwrap();
    act(add("chatgpt", "work@y.com"), state, &fake).unwrap();
    fake.calls();
    // The second is signed out by hand; the first moved to another plan,
    // shown the first time it is seen.
    fake.who
        .lock()
        .unwrap()
        .remove(&load(state).unwrap().home("chatgpt2"));
    fake.set(
        load(state).unwrap().home("chatgpt"),
        as_email("me@x.com", "pro"),
    );
    assert_eq!(
        act(None, state, &fake).unwrap(),
        "* chatgpt   ChatGPT pro   signed in as me@x.com\n\
         \x20 chatgpt2  ChatGPT plus  signed out (viy profile login signs in)\n\
         (* what /backend chatgpt or /backend claude takes)\n"
    );
    let default = |who: &str| Some(ProfileAction::Default { who: who.into() });
    assert_eq!(
        act(default("work@y.com"), state, &fake).unwrap(),
        "/backend chatgpt takes chatgpt2 now\n"
    );
    assert!(load(state).unwrap().is_default("chatgpt2"));
    let rename = Some(ProfileAction::Rename {
        old: "chatgpt2".into(),
        new: "work".into(),
    });
    assert_eq!(act(rename, state, &fake).unwrap(), "chatgpt2 is work now\n");
    assert!(load(state).unwrap().is_default("work"));
    let remove = Some(ProfileAction::Remove { who: "work".into() });
    assert_eq!(
        act(remove, state, &fake).unwrap(),
        "work (work@y.com, plus) is signed out and gone\n"
    );
    assert_eq!(fake.calls(), ["logout chatgpt work"]);
    let accounts = load(state).unwrap();
    assert!(!accounts.home("work").exists());
    assert_eq!(accounts.all().len(), 1);
    let login = Some(ProfileAction::Login {
        who: "me@x.com".into(),
        device_auth: true,
    });
    act(login, state, &fake).unwrap();
    assert_eq!(
        fake.calls(),
        ["login chatgpt chatgpt me@x.com --device-auth"]
    );
}

/// `viy login` with no profile adds the first ChatGPT one, as whoever
/// signs in; `viy logout` signs it out and keeps it.
#[test]
fn login_and_logout_act_on_the_default_chatgpt_profile() {
    let scratch = ScratchDir::new("profile-login").unwrap();
    let state = scratch.path();
    let fake = Fake::default();
    *fake.next.lock().unwrap() = Some(Some(as_email("me@x.com", "pro")));
    let mut out = Vec::new();
    login_default(state, &fake, false, false, &mut out).unwrap();
    assert_eq!(
        String::from_utf8(std::mem::take(&mut out)).unwrap(),
        "chatgpt: signed in as me@x.com\n\
         /backend chatgpt in a chat sends its turns to ChatGPT (viy logout signs out)\n"
    );
    assert_eq!(load(state).unwrap().all()[0].email, "me@x.com");
    login_default(state, &fake, false, true, &mut out).unwrap();
    logout_default(state, &fake, &mut out).unwrap();
    let failed = login_default(state, &fake, false, true, &mut out).unwrap_err();
    assert_eq!(failed.code, 1);
    assert_eq!(
        String::from_utf8(out).unwrap(),
        "chatgpt: signed in as me@x.com\n\
         chatgpt is signed out (viy login signs in again)\n\
         chatgpt: signed out (viy profile login signs in)\n"
    );
    assert_eq!(
        fake.calls(),
        ["login chatgpt chatgpt ", "logout chatgpt chatgpt"]
    );
    assert_eq!(load(state).unwrap().all().len(), 1);
}

/// The real ChatGPT sign-in is `codex login` with CODEX_HOME at the
/// profile's home, made private with the route's config.
#[test]
fn chatgpt_signs_in_with_codex_in_the_profiles_home() {
    let scratch = ScratchDir::new("profile-codex").unwrap();
    let bin = scratch.path().join("fake-codex");
    std::fs::write(
        &bin,
        "#!/bin/sh\necho \"$CODEX_HOME $*\" >> \"$CODEX_HOME/../called\"\n\
         [ \"$1\" = logout ] && [ -e \"$CODEX_HOME/../fail\" ] && exit 3\nexit 0\n",
    )
    .unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut cfg = Config::defaults();
    cfg.set("CODEX_BIN", &bin.display().to_string());
    let installed = Installed::new(&cfg);
    let home = scratch.path().join("accounts").join("chatgpt");
    make_home(&home).unwrap();
    installed
        .login(Backend::Chatgpt, &home, "me@x.com", false)
        .unwrap();
    installed
        .login(Backend::Chatgpt, &home, "me@x.com", true)
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(home.join("config.toml")).unwrap(),
        viy_codex::home::CONFIG
    );
    std::fs::write(home.join("catalog.json"), "{}").unwrap();
    installed.logout(Backend::Chatgpt, &home).unwrap();
    assert!(!home.join("catalog.json").exists());
    let h = home.display();
    assert_eq!(
        std::fs::read_to_string(scratch.path().join("accounts").join("called")).unwrap(),
        format!("{h} login\n{h} login --device-auth\n{h} logout\n")
    );
    // Codex's failure is viy's exit status; Codex said why.
    std::fs::write(scratch.path().join("accounts").join("fail"), "").unwrap();
    let failed = installed.logout(Backend::Chatgpt, &home).unwrap_err();
    assert_eq!((failed.code, failed.message()), (3, None));
}

/// The real Claude sign-in is `claude auth login` with CLAUDE_CONFIG_DIR
/// at the profile's home; who it is comes from `claude auth status`, run
/// as the route runs Claude Code.
#[test]
fn claude_signs_in_with_claude_code_in_the_profiles_home() {
    let scratch = ScratchDir::new("profile-claude").unwrap();
    let bin = scratch.path().join("fake-claude");
    std::fs::write(
        &bin,
        "#!/bin/sh\necho \"$CLAUDE_CONFIG_DIR $*\" >> \"$CLAUDE_CONFIG_DIR/../called\"\n\
         if [ \"$1 $2\" = 'auth status' ]; then\n\
           [ \"$HOME\" = \"$CLAUDE_CONFIG_DIR\" ] || exit 9\n\
           if [ -e \"$CLAUDE_CONFIG_DIR/signed\" ]; then\n\
             echo '{\"loggedIn\": true, \"authMethod\": \"claude.ai\", \"email\": \"me@c.com\", \
               \"subscriptionType\": \"max\", \"loginExpiresAt\": \"2099-01-04T00:00:00.000Z\"}'\n\
           else echo '{\"loggedIn\": false}'; fi\n\
           exit 0\n\
         fi\n\
         [ \"$2\" = login ] && touch \"$CLAUDE_CONFIG_DIR/signed\"\n\
         [ \"$2\" = logout ] && rm -f \"$CLAUDE_CONFIG_DIR/signed\"\n\
         exit 0\n",
    )
    .unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut cfg = Config::defaults();
    cfg.set("CLAUDE_BIN", &bin.display().to_string());
    let installed = Installed {
        claude_run: Some(scratch.path().join("run")),
        ..Installed::new(&cfg)
    };
    let home = scratch.path().join("accounts").join("claude");
    make_home(&home).unwrap();
    assert_eq!(installed.whoami(Backend::Claude, &home), Ok(None));
    installed
        .login(Backend::Claude, &home, "me@c.com", false)
        .unwrap();
    assert_eq!(
        installed.whoami(Backend::Claude, &home),
        Ok(Some(Whoami {
            email: Some("me@c.com".into()),
            plan: Some("max".into()),
            ends: Some("ends between 2099-01-01 and 2099-01-04".into()),
            renew: false,
        }))
    );
    installed.logout(Backend::Claude, &home).unwrap();
    let h = home.display();
    assert_eq!(
        std::fs::read_to_string(scratch.path().join("accounts").join("called")).unwrap(),
        format!(
            "{h} auth status --json\n{h} auth login --claudeai --email me@c.com\n\
             {h} auth status --json\n{h} auth logout\n"
        )
    );
    // The run folder the route uses, and the user's alone.
    let run = scratch.path().join("run");
    let mode = std::fs::metadata(&run).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o700);
}

/// Claude Code says when a sign-in ends, at the latest, and that it may
/// end three days before; within ten days, `add` and `login` renew it.
#[test]
fn a_claude_sign_in_ends_between_two_days() {
    let at = |s: &str| {
        chrono::DateTime::parse_from_rfc3339(s)
            .unwrap()
            .with_timezone(&chrono::Utc)
    };
    let now = at("2026-12-05T12:00:00Z");
    assert_eq!(
        claude_ends(at("2027-01-04T00:00:00Z"), now),
        ("ends between 2027-01-01 and 2027-01-04".into(), false)
    );
    assert_eq!(
        claude_ends(at("2026-12-14T00:00:00Z"), now),
        ("ends between 2026-12-11 and 2026-12-14".into(), true)
    );
    assert_eq!(
        claude_ends(at("2026-12-01T00:00:00Z"), now),
        (
            "may have ended between 2026-08-15 and 2026-12-01".into(),
            true
        )
    );
}

#[test]
fn add_claude_names_its_profiles_claude_claude2() {
    let scratch = ScratchDir::new("profile-add-claude").unwrap();
    let state = scratch.path();
    let fake = Fake::default();
    *fake.next.lock().unwrap() = Some(Some(Whoami {
        ends: Some("ends between 2027-01-01 and 2027-01-04".into()),
        ..as_email("me@c.com", "max")
    }));
    let said = act(add("claude", "me@c.com"), state, &fake).unwrap();
    assert_eq!(
        said,
        format!(
            "{}\nclaude: signed in as me@c.com, ends between 2027-01-01 and 2027-01-04: \
             /backend claude in a chat sends its turns there\n",
            browser_tip(Backend::Claude).unwrap()
        )
    );
    // The browser signed in as the other account: undone, and how to
    // choose.
    *fake.next.lock().unwrap() = Some(Some(as_email("me@c.com", "max")));
    let failed = act(add("claude", "other@c.com"), state, &fake).unwrap_err();
    assert_eq!(
        failed.message().unwrap(),
        "you signed in as me@c.com, not other@c.com: signed out again (viy profile add \
         claude me@c.com adds that account). To sign in as other@c.com, open the link \
         Claude Code prints in a private browser window"
    );
    assert_eq!(
        fake.calls(),
        [
            "login claude claude me@c.com",
            "login claude claude2 other@c.com",
            "logout claude claude2"
        ]
    );
    assert!(!load(state).unwrap().home("claude2").exists());
    act(add("claude", "two@c.com"), state, &fake).unwrap();
    assert_eq!(fake.calls(), ["login claude claude2 two@c.com"]);
    let said = act(None, state, &fake).unwrap();
    assert_eq!(
        said,
        "* claude   Claude  max   signed in as me@c.com, ends between 2027-01-01 and 2027-01-04\n\
         \x20 claude2  Claude  plus  signed in as two@c.com\n\
         (* what /backend chatgpt or /backend claude takes)\n"
    );
}
