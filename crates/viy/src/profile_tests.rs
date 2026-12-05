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
