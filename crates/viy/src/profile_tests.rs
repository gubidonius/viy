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
        ..Whoami::default()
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

/// Where the profile `backend` `email` lives in `state`.
fn home(state: &Path, backend: Backend, email: &str) -> PathBuf {
    Accounts::home_in(
        state,
        &Account {
            backend,
            email: email.into(),
            plan: None,
        },
    )
}

impl Programs for Fake {
    fn login(&self, backend: Backend, home: &Path, email: &str, how: &How) -> Result<(), Failure> {
        assert!(home.is_dir(), "the home exists before the sign-in");
        assert_eq!(leaf(home), email, "the home is named for the email");
        self.calls.lock().unwrap().push(format!(
            "login {} {email}{}",
            backend.name(),
            if how.device_auth {
                " --device-auth"
            } else {
                ""
            }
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

    fn sign_in_note(&self, backend: Backend, email: &str) -> Option<String> {
        (backend == Backend::Claude).then(|| format!("note: sign in as {email}"))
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
        device_auth: false,
        vault: None,
        in_chat: false,
    })
}

#[test]
fn add_signs_in_once_and_again_only_when_needed() {
    let scratch = ScratchDir::new("profile-add").unwrap();
    let state = scratch.path();
    let fake = Fake::default();
    let said = act(add("chatgpt", "Me@x.com"), state, &fake).unwrap();
    assert_eq!(
        said,
        "chatgpt me@x.com: signed in: in a chat on ChatGPT, /profile me@x.com sends the turns \
         there\n"
    );
    assert_eq!(fake.calls(), ["login chatgpt me@x.com"]);
    let accounts = load(state).unwrap();
    assert_eq!(
        accounts.all(),
        &[Account {
            backend: Backend::Chatgpt,
            email: "me@x.com".into(),
            plan: Some("plus".into()),
        }][..]
    );
    let me = home(state, Backend::Chatgpt, "me@x.com");
    assert_eq!(me, state.join("accounts/chatgpt/me@x.com"));
    let mode = std::fs::metadata(&me).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o700);
    // Signed in: nothing to do.
    let said = act(add("chatgpt", "ME@x.com"), state, &fake).unwrap();
    assert_eq!(said, "chatgpt me@x.com is signed in\n");
    assert!(fake.calls().is_empty());
    // Ending soon: signed in again, in the same home.
    fake.set(
        me.clone(),
        Whoami {
            renew: true,
            ..as_email("me@x.com", "plus")
        },
    );
    act(add("chatgpt", "me@x.com"), state, &fake).unwrap();
    assert_eq!(fake.calls(), ["login chatgpt me@x.com"]);
    // Signed in as someone else since: signed in again too.
    fake.set(me, as_email("other@z.com", "plus"));
    act(add("chatgpt", "me@x.com"), state, &fake).unwrap();
    assert_eq!(fake.calls(), ["login chatgpt me@x.com"]);
    // A second account has a home of its own.
    act(add("chatgpt", "work@y.com"), state, &fake).unwrap();
    assert_eq!(fake.calls(), ["login chatgpt work@y.com"]);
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
        ["login chatgpt me@x.com", "logout chatgpt me@x.com"]
    );
    assert!(load(state).unwrap().all().is_empty());
    assert!(!home(state, Backend::Chatgpt, "me@x.com").exists());
    // A sign-in left unfinished adds nothing either.
    *fake.next.lock().unwrap() = Some(None);
    let failed = act(add("chatgpt", "me@x.com"), state, &fake).unwrap_err();
    assert_eq!(
        failed.message(),
        Some("the sign-in did not finish: nothing was added")
    );
    assert!(load(state).unwrap().all().is_empty());
    fake.calls();
    // Only an email names a profile.
    for bad in ["not-an-email", "../x@y", "me@x/y"] {
        assert!(
            act(add("chatgpt", bad), state, &fake)
                .unwrap_err()
                .message()
                .unwrap()
                .contains("an email"),
            "{bad}"
        );
    }
    assert!(fake.calls().is_empty());
}

#[test]
fn list_remove_login_and_default() {
    let scratch = ScratchDir::new("profile-list").unwrap();
    let state = scratch.path();
    let fake = Fake::default();
    assert!(
        act(None, state, &fake)
            .unwrap()
            .starts_with("no profiles: viy profile add chatgpt|claude|abliteration <email>")
    );
    act(add("chatgpt", "me@x.com"), state, &fake).unwrap();
    act(add("chatgpt", "work@y.com"), state, &fake).unwrap();
    fake.calls();
    // The second is signed out by hand; the first moved to another plan,
    // shown the first time it is seen.
    fake.who
        .lock()
        .unwrap()
        .remove(&home(state, Backend::Chatgpt, "work@y.com"));
    fake.set(
        home(state, Backend::Chatgpt, "me@x.com"),
        as_email("me@x.com", "pro"),
    );
    assert_eq!(
        act(None, state, &fake).unwrap(),
        "* chatgpt  me@x.com    pro   signed in\n\
         \x20 chatgpt  work@y.com  plus  signed out (viy profile login chatgpt work@y.com signs in)\n\
         (* what /backend <backend> takes)\n"
    );
    let default = |backend: &str, email: &str| {
        Some(ProfileAction::Default {
            backend: backend.into(),
            email: email.into(),
        })
    };
    assert_eq!(
        act(default("chatgpt", "WORK@y.com"), state, &fake).unwrap(),
        "/backend chatgpt takes work@y.com now\n"
    );
    let accounts = load(state).unwrap();
    assert!(accounts.is_default(accounts.get(Backend::Chatgpt, "work@y.com").unwrap()));
    assert_eq!(
        act(default("claude", "work@y.com"), state, &fake)
            .unwrap_err()
            .message(),
        Some("no profile claude work@y.com (viy profile lists them)")
    );
    let remove = |email: &str| {
        Some(ProfileAction::Remove {
            backend: "chatgpt".into(),
            email: email.into(),
        })
    };
    assert_eq!(
        act(remove("work@y.com"), state, &fake).unwrap(),
        "chatgpt work@y.com is signed out and gone\n"
    );
    assert_eq!(fake.calls(), ["logout chatgpt work@y.com"]);
    assert!(!home(state, Backend::Chatgpt, "work@y.com").exists());
    assert_eq!(load(state).unwrap().all().len(), 1);
    assert!(act(remove("work@y.com"), state, &fake).is_err());
    let login = Some(ProfileAction::Login {
        backend: "chatgpt".into(),
        email: "me@x.com".into(),
        device_auth: true,
        vault: None,
    });
    act(login, state, &fake).unwrap();
    assert_eq!(fake.calls(), ["login chatgpt me@x.com --device-auth"]);
    // A home signed in as another account since says so.
    fake.set(
        home(state, Backend::Chatgpt, "me@x.com"),
        as_email("other@z.com", "plus"),
    );
    assert_eq!(
        act(None, state, &fake).unwrap(),
        "* chatgpt  me@x.com  plus  signed in as other@z.com, not as this profile \
         (viy profile login chatgpt me@x.com signs in again)\n\
         (* what /backend <backend> takes)\n"
    );
}

/// `viy login` signs the default ChatGPT profile in again; `viy logout`
/// signs it out and keeps it. Without one, `viy profile add` is the way.
#[test]
fn login_and_logout_act_on_the_default_chatgpt_profile() {
    let scratch = ScratchDir::new("profile-login").unwrap();
    let state = scratch.path();
    let fake = Fake::default();
    let mut out = Vec::new();
    let failed = login_default(state, &fake, false, false, &mut out).unwrap_err();
    assert_eq!(failed.code, 1);
    assert_eq!(
        String::from_utf8(std::mem::take(&mut out)).unwrap(),
        "no ChatGPT profile: viy profile add chatgpt <email> signs one in\n"
    );
    act(add("chatgpt", "me@x.com"), state, &fake).unwrap();
    fake.calls();
    login_default(state, &fake, false, false, &mut out).unwrap();
    assert_eq!(
        String::from_utf8(std::mem::take(&mut out)).unwrap(),
        "chatgpt me@x.com: signed in\n\
         /backend chatgpt in a chat sends its turns to ChatGPT (viy logout signs out)\n"
    );
    login_default(state, &fake, false, true, &mut out).unwrap();
    logout_default(state, &fake, &mut out).unwrap();
    let failed = login_default(state, &fake, false, true, &mut out).unwrap_err();
    assert_eq!(failed.code, 1);
    assert_eq!(
        String::from_utf8(out).unwrap(),
        "chatgpt me@x.com: signed in\n\
         chatgpt me@x.com is signed out (viy login signs in again)\n\
         chatgpt me@x.com: signed out (viy profile login chatgpt me@x.com signs in)\n"
    );
    assert_eq!(
        fake.calls(),
        ["login chatgpt me@x.com", "logout chatgpt me@x.com"]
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
        .login(Backend::Chatgpt, &home, "me@x.com", &How::default())
        .unwrap();
    installed
        .login(
            Backend::Chatgpt,
            &home,
            "me@x.com",
            &How {
                device_auth: true,
                ..How::default()
            },
        )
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
         [ \"$2\" = login ] && cat \"$BROWSER\" >> \"$CLAUDE_CONFIG_DIR/../browser\" && \
           touch \"$CLAUDE_CONFIG_DIR/signed\"\n\
         [ \"$2\" = logout ] && rm -f \"$CLAUDE_CONFIG_DIR/signed\"\n\
         exit 0\n",
    )
    .unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut cfg = Config::defaults();
    cfg.set("CLAUDE_BIN", &bin.display().to_string());
    let browser = PrivateBrowser::from_entry(
        "[Desktop Entry]\nName=Fox\n[Desktop Action new-private-window]\n\
         Exec=/opt/fox --private-window %u\n",
    );
    let installed = Installed {
        claude_run: Some(scratch.path().join("run")),
        private: OnceLock::from(browser),
        ..Installed::new(&cfg)
    };
    let home = scratch.path().join("accounts").join("claude");
    make_home(&home).unwrap();
    assert_eq!(installed.whoami(Backend::Claude, &home), Ok(None));
    installed
        .login(Backend::Claude, &home, "me@c.com", &How::default())
        .unwrap();
    assert_eq!(
        installed.whoami(Backend::Claude, &home),
        Ok(Some(Whoami {
            email: Some("me@c.com".into()),
            plan: Some("max".into()),
            ends: Some("ends between 2099-01-01 and 2099-01-04".into()),
            ..Whoami::default()
        }))
    );
    // Claude Code opened claude.ai with a private window's opener, gone
    // after.
    assert_eq!(
        std::fs::read_to_string(scratch.path().join("accounts").join("browser")).unwrap(),
        "#!/bin/sh\nexec '/opt/fox' '--private-window' \"$@\"\n"
    );
    assert!(!home.join("open-private").exists());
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

/// Before a Claude sign-in: where the browser opens, and as whom to
/// sign in.
#[test]
fn the_claude_sign_in_says_where_to_choose_the_account() {
    let cfg = Config::defaults();
    let installed = |browser| Installed {
        private: OnceLock::from(browser),
        ..Installed::new(&cfg)
    };
    let fox = PrivateBrowser::from_entry(
        "[Desktop Entry]\nName=Fox\n[Desktop Action new-private-window]\nExec=fox -p %u\n",
    );
    assert_eq!(
        installed(fox).sign_in_note(Backend::Claude, "me@c.com"),
        Some(
            "claude.ai opens in a private Fox window, so the account the browser is signed \
             in to is not taken: sign in there as me@c.com. (A private window left open \
             shares its sign-in: close those first.)"
                .into()
        )
    );
    assert_eq!(
        installed(None).sign_in_note(Backend::Claude, "me@c.com"),
        Some(
            "A browser already signed in to claude.ai signs in as that account without \
             asking: to sign in as me@c.com, close the tab that opens and open the link \
             Claude Code prints in a private window."
                .into()
        )
    );
    assert_eq!(
        installed(None).sign_in_note(Backend::Chatgpt, "me@x.com"),
        None
    );
}

#[test]
fn add_claude_says_how_to_choose_and_undoes_another_account() {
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
        "note: sign in as me@c.com\n\
         claude me@c.com: signed in, ends between 2027-01-01 and 2027-01-04: \
         in a chat on Claude, /profile me@c.com sends the turns there\n"
    );
    // The browser signed in as the other account: undone.
    *fake.next.lock().unwrap() = Some(Some(as_email("me@c.com", "max")));
    let failed = act(add("claude", "other@c.com"), state, &fake).unwrap_err();
    assert_eq!(
        failed.message().unwrap(),
        "you signed in as me@c.com, not other@c.com: signed out again (viy profile add \
         claude me@c.com adds that account)"
    );
    assert_eq!(
        fake.calls(),
        [
            "login claude me@c.com",
            "login claude other@c.com",
            "logout claude other@c.com"
        ]
    );
    assert!(!home(state, Backend::Claude, "other@c.com").exists());
    act(add("claude", "two@c.com"), state, &fake).unwrap();
    assert_eq!(fake.calls(), ["login claude two@c.com"]);
    let said = act(None, state, &fake).unwrap();
    assert_eq!(
        said,
        "* claude  me@c.com   max   signed in, ends between 2027-01-01 and 2027-01-04\n\
         \x20 claude  two@c.com  plus  signed in\n\
         (* what /backend <backend> takes)\n"
    );
}

/// The chat's `/profile` popup lists the emails on the chat's backend and
/// `add `, and sees one added; on the pod, nothing (kb d208).
#[test]
fn profile_values_follow_the_profiles_on_the_chats_backend() {
    let scratch = ScratchDir::new("profile-values").unwrap();
    let state = scratch.path();
    let values = profile_values(state.to_path_buf());
    assert_eq!(values("profile", Some("claude")), ["add "]);
    let fake = Fake::default();
    act(add("claude", "me@c.com"), state, &fake).unwrap();
    act(add("chatgpt", "work@y.com"), state, &fake).unwrap();
    assert_eq!(values("profile", Some("claude")), ["me@c.com", "add "]);
    act(add("claude", "two@c.com"), state, &fake).unwrap();
    assert_eq!(
        values("profile", Some("claude")),
        ["me@c.com", "two@c.com", "add "]
    );
    assert_eq!(values("profile", Some("chatgpt")), ["work@y.com", "add "]);
    assert!(values("profile", None).is_empty());
    assert!(values("backend", Some("claude")).is_empty());
}

/// A chat's `/profile add` runs `viy profile add ... --in-chat`, which
/// goes to the profile itself: no hint at the end.
#[test]
fn add_in_a_chat_ends_with_the_sign_in() {
    let scratch = ScratchDir::new("profile-add-in-chat").unwrap();
    let fake = Fake::default();
    let said = act(
        Some(ProfileAction::Add {
            backend: "chatgpt".into(),
            email: "me@x.com".into(),
            device_auth: false,
            vault: None,
            in_chat: true,
        }),
        scratch.path(),
        &fake,
    )
    .unwrap();
    assert_eq!(said, "chatgpt me@x.com: signed in\n");
}

/// kb d210: an abliteration.ai profile is a key, said to work with what
/// is left to spend; one that does not work says how to give it another.
#[test]
fn an_abliteration_profile_is_a_key_and_its_balance() {
    let scratch = ScratchDir::new("profile-abliteration").unwrap();
    let state = scratch.path();
    let fake = Fake::default();
    *fake.next.lock().unwrap() = Some(Some(Whoami {
        balance: Some(10.923_68),
        ..Whoami::default()
    }));
    let said = act(add("abliteration", "me@a.com"), state, &fake).unwrap();
    assert_eq!(
        said,
        "abliteration me@a.com: key works, $10.92 left: in a chat on abliteration.ai, /profile \
         me@a.com sends the turns there\n"
    );
    assert_eq!(fake.calls(), ["login abliteration me@a.com"]);
    fake.set(
        home(state, Backend::Chatgpt, "me@x.com"),
        as_email("me@x.com", "plus"),
    );
    act(add("chatgpt", "me@x.com"), state, &fake).unwrap();
    fake.calls();
    assert_eq!(
        act(None, state, &fake).unwrap(),
        "* abliteration  me@a.com        key works, $10.92 left\n\
         * chatgpt       me@x.com  plus  signed in\n\
         (* what /backend <backend> takes)\n"
    );
    // A key that stopped working: add takes a new one.
    fake.who
        .lock()
        .unwrap()
        .remove(&home(state, Backend::Abliteration, "me@a.com"));
    assert!(act(None, state, &fake).unwrap().contains(
        "me@a.com        no working key (viy profile login abliteration me@a.com gives it one)"
    ));
    *fake.next.lock().unwrap() = Some(None);
    let failed = act(add("abliteration", "me@a.com"), state, &fake).unwrap_err();
    assert_eq!(
        failed.message(),
        Some("the key does not work: nothing was added")
    );
}

/// A fake tok for [`take_key`]: `list` shows `abliteration-ai` open;
/// `get` answers its key; `add` writes its argv, TOK_PIN and the value it
/// read to LOG.
const TOK: &str = r#"#!/bin/sh
case "$1" in
  list) echo "abliteration-ai   $ABLITERATION_AI   open (no PIN to read)" ;;
  get) echo ak_adopted ;;
  add) read value; echo "$* pin=$TOK_PIN value=$value" >> LOG ;;
esac
"#;

struct KeyRig {
    scratch: ScratchDir,
    tok: Tok,
    home: PathBuf,
}

fn key_rig() -> KeyRig {
    let scratch = ScratchDir::new("profile-take-key").unwrap();
    let bin = scratch.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let log = scratch.path().join("tok.log");
    std::fs::write(
        bin.join("tok"),
        TOK.replace("LOG", &log.display().to_string()),
    )
    .unwrap();
    std::fs::set_permissions(bin.join("tok"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let tok = Tok::with_env([("PATH".into(), bin.into_os_string())]);
    let home = scratch.path().join("me@a.com");
    make_home(&home).unwrap();
    KeyRig { scratch, tok, home }
}

impl KeyRig {
    fn take(
        &self,
        how: &How,
        replies: Vec<viy_testkit::http::Reply>,
        answers: &[&str],
    ) -> (
        Result<(), Failure>,
        Vec<String>,
        Vec<String>,
        Vec<viy_http::Request>,
    ) {
        let http = Arc::new(viy_testkit::http::FakeHttp::new(replies));
        let mut answers = answers.iter().map(|a| (*a).to_string());
        let mut asked = Vec::new();
        let mut said = Vec::new();
        let keys = Keys {
            tok: &self.tok,
            http: Arc::clone(&http) as Arc<dyn HttpClient>,
            base: "https://api.example.test",
        };
        let done = take_key(
            &self.home,
            "me@a.com",
            how,
            &keys,
            &mut |prompt| {
                asked.push(prompt.to_string());
                answers.next().ok_or_else(|| "nothing was given".into())
            },
            &mut |line| said.push(line.to_string()),
        );
        (done, asked, said, http.sent())
    }

    fn tok_log(&self) -> String {
        std::fs::read_to_string(self.scratch.path().join("tok.log")).unwrap_or_default()
    }

    fn noted(&self) -> Option<String> {
        viy_abliteration::Home::new(&self.home).vault().unwrap()
    }
}

fn credits() -> viy_testkit::http::Reply {
    viy_testkit::http::Reply::answer(200, r#"{"data":{"total_credits":11.0,"total_usage":0.5}}"#)
}

#[test]
fn a_new_abliteration_key_is_checked_then_kept_in_the_vault() {
    let rig = key_rig();
    let (done, asked, said, sent) =
        rig.take(&How::default(), vec![credits()], &["ak_new", "1234567890"]);
    done.unwrap();
    assert_eq!(
        asked,
        [
            "abliteration.ai API key for me@a.com (ak_..., not shown): ",
            "tok PIN, to keep the key in the vault (not shown): ",
        ]
    );
    assert_eq!(
        said,
        [
            "abliteration.ai takes the key: $10.50 left",
            "kept in the vault as abliteration-me@a.com (open: viy reads it without the PIN)",
        ]
    );
    // Checked with the balance, which is not billed.
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].url, "https://api.example.test/v1/credits");
    assert_eq!(sent[0].header_value("authorization"), Some("Bearer ak_new"));
    // The PIN in tok's environment, the key on its stdin: neither in argv.
    assert_eq!(
        rig.tok_log(),
        "add abliteration-me@a.com --open pin=1234567890 value=ak_new\n"
    );
    assert_eq!(rig.noted().as_deref(), Some("abliteration-me@a.com"));
    let file = std::fs::read_to_string(rig.home.join("key.json")).unwrap();
    assert!(!file.contains("ak_new"), "{file}");
}

/// kb d213: the console note, said before the key is asked for, names the
/// place the key goes; without tok it says nothing of a vault or a PIN.
#[test]
fn the_console_note_says_where_the_key_is_kept() {
    let with_tok = where_the_key_is_kept(true);
    assert!(
        with_tok.contains("tok vault") && with_tok.contains("PIN"),
        "{with_tok}"
    );
    let without = where_the_key_is_kept(false);
    assert_eq!(
        without,
        "viy keeps it in the profile's folder, where only you can read it"
    );
    assert!(!without.contains("tok") && !without.contains("PIN"));
}

/// kb d213: where tok is not installed, a new key checked by the API is
/// kept in the profile's home, which only the user can read, and no PIN
/// is asked for.
#[test]
fn without_tok_a_new_abliteration_key_is_kept_in_the_home() {
    let mut rig = key_rig();
    rig.tok = Tok::with_env([("PATH".into(), "/nonexistent".into())]);
    let (done, asked, said, sent) = rig.take(&How::default(), vec![credits()], &["ak_new"]);
    done.unwrap();
    assert_eq!(
        asked,
        ["abliteration.ai API key for me@a.com (ak_..., not shown): "]
    );
    let file = rig.home.join("key.json");
    assert_eq!(
        said,
        [
            "abliteration.ai takes the key: $10.50 left".to_string(),
            format!("kept in {}, which only you can read", file.display()),
        ]
    );
    assert_eq!(sent.len(), 1);
    assert_eq!(rig.noted(), None);
    assert_eq!(
        std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        viy_abliteration::Home::new(&rig.home).key(&rig.tok),
        Ok("ak_new".into())
    );
    // A refused key is not kept: the one before stays.
    let refused = viy_testkit::http::Reply::answer(
        401,
        r#"{"error": {"type": "auth_error", "message": "Invalid API key"}}"#,
    );
    let (done, _, _, _) = rig.take(&How::default(), vec![refused], &["ak_bad"]);
    assert!(done.is_err());
    assert_eq!(
        viy_abliteration::Home::new(&rig.home).key(&rig.tok),
        Ok("ak_new".into())
    );
    // --vault names an entry, which needs tok.
    let how = How {
        vault: Some("abliteration-ai".into()),
        ..How::default()
    };
    let (done, _, _, _) = rig.take(&how, Vec::new(), &[]);
    assert_eq!(done.unwrap_err().message(), Some("tok is not installed"));
}

#[test]
fn a_key_that_is_not_one_or_is_refused_is_not_kept() {
    let rig = key_rig();
    let (done, asked, _, sent) = rig.take(&How::default(), Vec::new(), &["1234567890"]);
    assert_eq!(
        done.unwrap_err().message(),
        Some(
            "that is not an abliteration.ai project API key (one starts with ak_): nothing was kept"
        )
    );
    assert_eq!(asked.len(), 1);
    assert!(sent.is_empty());
    let refused = viy_testkit::http::Reply::answer(
        401,
        r#"{"error": {"type": "auth_error", "message": "Invalid API key"}}"#,
    );
    let (done, asked, _, _) = rig.take(&How::default(), vec![refused], &["ak_bad", "1234567890"]);
    assert!(
        done.unwrap_err()
            .message()
            .unwrap()
            .starts_with("abliteration.ai refused the API key (Invalid API key)"),
    );
    // The PIN was not asked for, and nothing went to the vault.
    assert_eq!(asked.len(), 1);
    assert_eq!(rig.tok_log(), "");
    assert_eq!(rig.noted(), None);
}

#[test]
fn vault_takes_an_open_entry_the_vault_holds_already() {
    let rig = key_rig();
    let how = How {
        vault: Some("abliteration-ai".into()),
        ..How::default()
    };
    let (done, asked, said, sent) = rig.take(&how, vec![credits()], &[]);
    done.unwrap();
    assert!(asked.is_empty());
    assert_eq!(
        said,
        ["abliteration.ai takes the key in abliteration-ai: $10.50 left"]
    );
    assert_eq!(
        sent[0].header_value("authorization"),
        Some("Bearer ak_adopted")
    );
    assert_eq!(rig.tok_log(), "");
    assert_eq!(rig.noted().as_deref(), Some("abliteration-ai"));
    let missing = How {
        vault: Some("nope".into()),
        ..How::default()
    };
    let (done, _, _, _) = rig.take(&missing, Vec::new(), &[]);
    assert_eq!(
        done.unwrap_err().message(),
        Some("the vault has no token named nope")
    );
}
