//! `viy profile` (kb d205): the subscription accounts `/backend` picks.
//! Each has a home of its own; signing in and out is the backend's own
//! program's (`codex login`, `claude auth login`), run in that home at the
//! terminal, and who is signed in is what that program reports. viy never
//! reads the sign-in itself.

use std::io::Write;
use std::path::Path;
use std::path::PathBuf;

use clap::Args;
use clap::Subcommand;
use viy_config::Config;
use viy_config::Paths;
use viy_config::accounts::Account;
use viy_config::accounts::Accounts;
use viy_config::accounts::Backend;

use crate::Failure;

/// `viy profile`.
#[derive(Debug, Args)]
pub struct ProfileArgs {
    #[command(subcommand)]
    pub action: Option<ProfileAction>,
}

#[derive(Debug, Subcommand)]
pub enum ProfileAction {
    /// Sign in to an account and add it (again: sign in again if it has to).
    Add {
        #[arg(value_parser = ["chatgpt", "claude"])]
        backend: String,
        email: String,
        #[arg(
            long,
            help = "the profile's name (default: the backend's, then 2, 3...)"
        )]
        name: Option<String>,
        #[arg(
            long,
            help = "ChatGPT: sign in with a code shown here, in a browser anywhere"
        )]
        device_auth: bool,
    },
    /// Sign in to a profile again.
    Login {
        #[arg(value_name = "NAME_OR_EMAIL")]
        who: String,
        #[arg(
            long,
            help = "ChatGPT: sign in with a code shown here, in a browser anywhere"
        )]
        device_auth: bool,
    },
    /// Sign out of a profile and delete it.
    Remove {
        #[arg(value_name = "NAME_OR_EMAIL")]
        who: String,
    },
    /// Rename a profile.
    Rename { old: String, new: String },
    /// Make a profile the one its backend's name stands for in /backend.
    Default {
        #[arg(value_name = "NAME_OR_EMAIL")]
        who: String,
    },
}

/// Who a home is signed in as, as its program reports it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Whoami {
    pub email: Option<String>,
    pub plan: Option<String>,
    /// When the sign-in ends, as said to the user, when known.
    pub ends: Option<String>,
    /// It has ended, or ends soon enough to sign in again now.
    pub renew: bool,
}

/// The backends' own programs (a test's fake in tests).
pub(crate) trait Programs {
    /// The backend's sign-in, in `home`, at the terminal.
    fn login(
        &self,
        backend: Backend,
        home: &Path,
        email: &str,
        device_auth: bool,
    ) -> Result<(), Failure>;
    fn logout(&self, backend: Backend, home: &Path) -> Result<(), Failure>;
    /// Who `home` is signed in as; `None` when it is not.
    fn whoami(&self, backend: Backend, home: &Path) -> Result<Option<Whoami>, String>;
}

/// Codex and Claude Code, as CODEX_BIN and CLAUDE_BIN name them.
pub(crate) struct Installed {
    codex: PathBuf,
    claude: PathBuf,
    /// Where `claude auth status` runs, as the route runs Claude Code;
    /// `None`: the route's own folder.
    claude_run: Option<PathBuf>,
}

impl Installed {
    pub fn new(cfg: &Config) -> Self {
        let bin = |key: &str, default: &str| {
            PathBuf::from(
                cfg.get(key)
                    .map(str::trim)
                    .filter(|b| !b.is_empty())
                    .unwrap_or(default),
            )
        };
        Self {
            codex: bin("CODEX_BIN", "codex"),
            claude: bin("CLAUDE_BIN", "claude"),
            claude_run: None,
        }
    }

    fn codex_home(&self, home: &Path) -> viy_codex::Home {
        viy_codex::Home::new(home, &self.codex)
    }

    fn claude_home(&self, home: &Path) -> viy_claude::Home {
        viy_claude::Home::new(home, &self.claude)
    }

    fn claude_run(&self) -> Result<viy_claude::Run, String> {
        match &self.claude_run {
            Some(dir) => Ok(viy_claude::Run::new(dir)),
            None => viy_claude::Run::for_user().map_err(|e| e.to_string()),
        }
    }
}

fn runtime() -> Result<tokio::runtime::Runtime, String> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())
}

/// What a Claude sign-in's end says at `now`: the days it may end between
/// (kb f218), and whether to sign in again now (kb f219).
fn claude_ends(
    ends: chrono::DateTime<chrono::Utc>,
    now: chrono::DateTime<chrono::Utc>,
) -> (String, bool) {
    let day = |t: chrono::DateTime<chrono::Utc>| t.format("%Y-%m-%d").to_string();
    let earliest = ends - chrono::Duration::days(viy_claude::home::ENDS_EARLY_DAYS);
    let span = format!("between {} and {}", day(earliest), day(ends));
    let said = if ends <= now {
        format!("may have ended {span}")
    } else {
        format!("ends {span}")
    };
    let renew = ends - now < chrono::Duration::days(viy_claude::home::RENEW_DAYS);
    (said, renew)
}

impl Programs for Installed {
    fn login(
        &self,
        backend: Backend,
        home: &Path,
        email: &str,
        device_auth: bool,
    ) -> Result<(), Failure> {
        match backend {
            Backend::Chatgpt => {
                let mut args = vec!["login".to_string()];
                if device_auth {
                    args.push("--device-auth".into());
                }
                codex(&self.codex_home(home), &args)
            }
            Backend::Claude => {
                // The browser opens on claude.ai's sign-in for this email;
                // a Console (API key) sign-in is not what the route takes.
                let mut args = vec!["auth".to_string(), "login".into(), "--claudeai".into()];
                if !email.is_empty() {
                    args.extend(["--email".into(), email.to_string()]);
                }
                claude(&self.claude_home(home), &args)
            }
        }
    }

    fn logout(&self, backend: Backend, home: &Path) -> Result<(), Failure> {
        match backend {
            Backend::Chatgpt => {
                let home = self.codex_home(home);
                codex(&home, &["logout".to_string()])?;
                // The model list was that account's.
                for file in [home.catalog_file(), home.models_cache()] {
                    let _ = std::fs::remove_file(file);
                }
                Ok(())
            }
            Backend::Claude => claude(
                &self.claude_home(home),
                &["auth".to_string(), "logout".into()],
            ),
        }
    }

    fn whoami(&self, backend: Backend, home: &Path) -> Result<Option<Whoami>, String> {
        match backend {
            Backend::Chatgpt => {
                let signed = runtime()?.block_on(viy_codex::signed_in(&self.codex_home(home)))?;
                Ok(signed.map(|s| Whoami {
                    email: s.email,
                    plan: s.plan,
                    ends: None,
                    renew: false,
                }))
            }
            Backend::Claude => {
                let run = self.claude_run()?;
                let signed =
                    runtime()?.block_on(viy_claude::signed_in(&self.claude_home(home), &run))?;
                Ok(signed.map(|s| {
                    let (ends, renew) = s
                        .ends_at()
                        .map(|t| claude_ends(t, chrono::Utc::now()))
                        .unzip();
                    Whoami {
                        email: s.email,
                        plan: s.plan,
                        ends,
                        renew: renew.unwrap_or(false),
                    }
                }))
            }
        }
    }
}

/// Runs `codex <args>` in `home` at the terminal; Codex says how it went.
pub(crate) fn codex(home: &viy_codex::Home, args: &[String]) -> Result<(), Failure> {
    home.prepare()
        .map_err(|e| Failure::from(format!("{}: {e}", home.dir.display())))?;
    let status = home.cli(args).status().map_err(|e| {
        Failure::from(format!(
            "could not start {} ({e}); install Codex or set CODEX_BIN",
            home.bin.display()
        ))
    })?;
    if status.success() {
        Ok(())
    } else {
        Err(Failure::silent(status.code().unwrap_or(1)))
    }
}

/// Runs `claude <args>` in `home` at the terminal; Claude Code says how it
/// went.
pub(crate) fn claude(home: &viy_claude::Home, args: &[String]) -> Result<(), Failure> {
    home.prepare()
        .map_err(|e| Failure::from(format!("{}: {e}", home.dir.display())))?;
    let status = home.cli(args).status().map_err(|e| {
        Failure::from(format!(
            "could not start {} ({e}); install Claude Code or set CLAUDE_BIN",
            home.bin.display()
        ))
    })?;
    if status.success() {
        Ok(())
    } else {
        Err(Failure::silent(status.code().unwrap_or(1)))
    }
}

pub fn cmd_profile(
    args: &ProfileArgs,
    paths: &Paths,
    cfg: &Config,
    out: &mut (dyn Write + Send),
) -> Result<(), Failure> {
    run(args, &paths.state_dir(), &Installed::new(cfg), out)
}

macro_rules! say {
    ($out:expr, $($arg:tt)*) => {
        writeln!($out, $($arg)*).map_err(|e| Failure::from(e.to_string()))?
    };
}

pub(crate) fn run(
    args: &ProfileArgs,
    state_dir: &Path,
    programs: &dyn Programs,
    out: &mut (dyn Write + Send),
) -> Result<(), Failure> {
    let mut accounts = load(state_dir)?;
    match &args.action {
        None => list(&mut accounts, programs, out),
        Some(ProfileAction::Add {
            backend,
            email,
            name,
            device_auth,
        }) => {
            let backend = Backend::parse(backend).ok_or("backend: chatgpt or claude")?;
            add(
                &mut accounts,
                programs,
                backend,
                email,
                name.as_deref(),
                *device_auth,
                out,
            )
        }
        Some(ProfileAction::Login { who, device_auth }) => {
            let name = accounts.find(who)?.name.clone();
            sign_in(&mut accounts, programs, &name, *device_auth, out)
        }
        Some(ProfileAction::Remove { who }) => remove(&mut accounts, programs, who, out),
        Some(ProfileAction::Rename { old, new }) => {
            let old = accounts.find(old)?.name.clone();
            accounts.rename(&old, new)?;
            save(&accounts)?;
            say!(out, "{old} is {new} now");
            Ok(())
        }
        Some(ProfileAction::Default { who }) => {
            let name = accounts.find(who)?.name.clone();
            let backend = accounts.set_default(&name)?;
            save(&accounts)?;
            say!(out, "/backend {} takes {name} now", backend.name());
            Ok(())
        }
    }
}

pub(crate) fn load(state_dir: &Path) -> Result<Accounts, Failure> {
    Accounts::load(state_dir).map_err(|e| Failure::from(e.to_string()))
}

fn save(accounts: &Accounts) -> Result<(), Failure> {
    accounts.save().map_err(|e| Failure::from(e.to_string()))
}

/// What a sign-in says: `signed in as me@x.com (plus)`, and when it ends.
fn state(who: &Result<Option<Whoami>, String>) -> String {
    match who {
        Ok(Some(w)) => {
            let mut said = "signed in".to_string();
            if let Some(email) = &w.email {
                said.push_str(&format!(" as {email}"));
            }
            if let Some(ends) = &w.ends {
                said.push_str(&format!(", {ends}"));
            }
            if w.renew {
                said.push_str(" (viy profile login renews it)");
            }
            said
        }
        Ok(None) => "signed out (viy profile login signs in)".into(),
        Err(why) => format!("unknown: {why}"),
    }
}

/// `viy profile`: every account, who it is signed in as, the defaults.
fn list(
    accounts: &mut Accounts,
    programs: &dyn Programs,
    out: &mut (dyn Write + Send),
) -> Result<(), Failure> {
    if accounts.all().is_empty() {
        say!(
            out,
            "no profiles: viy profile add chatgpt <email> or viy profile add claude <email> signs one in"
        );
        return Ok(());
    }
    let all: Vec<Account> = accounts.all().to_vec();
    let mut states = Vec::new();
    let mut learned = false;
    for a in &all {
        let who = programs.whoami(a.backend, &accounts.home(&a.name));
        if let Ok(Some(w)) = &who
            && let Some(email) = &w.email
            && (a.email != *email || a.plan != w.plan)
        {
            accounts.update(&a.name, email, w.plan.clone());
            learned = true;
        }
        states.push(state(&who));
    }
    if learned {
        save(accounts)?;
    }
    let width = all.iter().map(|a| a.name.len()).max().unwrap_or(0);
    let plans = accounts
        .all()
        .iter()
        .map(|a| a.plan.as_deref().unwrap_or(""));
    let plan_width = plans.map(str::len).max().unwrap_or(0);
    for (a, state) in accounts.all().iter().zip(states) {
        let mark = if accounts.is_default(&a.name) {
            "*"
        } else {
            " "
        };
        let mut kind = format!("{:<7}", a.backend.title());
        if plan_width > 0 {
            let plan = a.plan.as_deref().unwrap_or("");
            kind = format!("{kind} {plan:<plan_width$}");
        }
        say!(out, "{mark} {:<width$}  {kind}  {state}", a.name);
    }
    say!(out, "(* what /backend chatgpt or /backend claude takes)");
    Ok(())
}

fn add(
    accounts: &mut Accounts,
    programs: &dyn Programs,
    backend: Backend,
    email: &str,
    name: Option<&str>,
    device_auth: bool,
    out: &mut (dyn Write + Send),
) -> Result<(), Failure> {
    let email = email.trim();
    if !email.contains('@') {
        return Err(format!("{email}: an email, the account's").into());
    }
    let known = accounts
        .all()
        .iter()
        .find(|a| a.backend == backend && a.email.eq_ignore_ascii_case(email))
        .map(|a| a.name.clone());
    if let Some(name) = known {
        let who = programs.whoami(backend, &accounts.home(&name));
        if let Ok(Some(w)) = &who
            && !w.renew
        {
            say!(out, "{name} is {}", state(&who));
            return Ok(());
        }
        return sign_in(accounts, programs, &name, device_auth, out);
    }
    let name = name.map_or_else(|| accounts.next_name(backend), str::to_string);
    accounts.insert(Account {
        name: name.clone(),
        backend,
        email: email.to_string(),
        plan: None,
    })?;
    let home = accounts.home(&name);
    let undo = |accounts: &mut Accounts| {
        accounts.remove(&name);
        let _ = std::fs::remove_dir_all(&home);
    };
    if let Some(tip) = browser_tip(backend) {
        say!(out, "{tip}");
    }
    if let Err(f) =
        make_home(&home).and_then(|()| programs.login(backend, &home, email, device_auth))
    {
        undo(accounts);
        return Err(f);
    }
    match check(accounts, programs, &name, email) {
        Ok(said) => {
            save(accounts)?;
            say!(
                out,
                "{said}: /backend {name} in a chat sends its turns there"
            );
            Ok(())
        }
        Err(f) => {
            let _ = programs.logout(backend, &home);
            undo(accounts);
            Err(f)
        }
    }
}

/// Signs `name` in again and checks it is still the same account.
fn sign_in(
    accounts: &mut Accounts,
    programs: &dyn Programs,
    name: &str,
    device_auth: bool,
    out: &mut (dyn Write + Send),
) -> Result<(), Failure> {
    let account = accounts.get(name).cloned().ok_or("no such profile")?;
    let home = accounts.home(name);
    make_home(&home)?;
    if let Some(tip) = browser_tip(account.backend) {
        say!(out, "{tip}");
    }
    programs.login(account.backend, &home, &account.email, device_auth)?;
    match check(accounts, programs, name, &account.email) {
        Ok(said) => {
            save(accounts)?;
            say!(out, "{said}");
            Ok(())
        }
        Err(f) => {
            let _ = programs.logout(account.backend, &home);
            Err(f)
        }
    }
}

/// What to know before the backend's sign-in opens the browser: claude.ai
/// signs in as the account the browser is signed in to, without asking,
/// and `claude auth login --email` only fills in its login page. The link
/// Claude Code prints returns to it on `localhost`, from any window.
fn browser_tip(backend: Backend) -> Option<&'static str> {
    (backend == Backend::Claude).then_some(
        "A browser already signed in to claude.ai signs in as that account without asking: \
         to choose another, close the tab that opens and open the link Claude Code prints \
         in a private window.",
    )
}

/// After a sign-in: who the home is signed in as must be `email` (any,
/// when `email` is empty). Notes the email and plan the account reported.
fn check(
    accounts: &mut Accounts,
    programs: &dyn Programs,
    name: &str,
    email: &str,
) -> Result<String, Failure> {
    let backend = accounts
        .get(name)
        .map(|a| a.backend)
        .ok_or("no such profile")?;
    let who = programs.whoami(backend, &accounts.home(name));
    let w = match &who {
        Ok(Some(w)) => w.clone(),
        Ok(None) => return Err("the sign-in did not finish: nothing was added".into()),
        // Signed in, but the program cannot say as whom: take the email
        // given.
        Err(_) => Whoami::default(),
    };
    let reported = w.email.clone().unwrap_or_else(|| email.to_string());
    if !email.is_empty() && !reported.eq_ignore_ascii_case(email) {
        let mut said = format!(
            "you signed in as {reported}, not {email}: signed out again \
             (viy profile add {} {reported} adds that account)",
            backend.name()
        );
        if backend == Backend::Claude {
            said.push_str(&format!(
                ". To sign in as {email}, open the link Claude Code prints in a private \
                 browser window"
            ));
        }
        return Err(said.into());
    }
    accounts.update(name, &reported, w.plan.clone());
    Ok(format!(
        "{name}: {}",
        state(&Ok(Some(Whoami {
            email: Some(reported),
            ..w
        })))
    ))
}

fn remove(
    accounts: &mut Accounts,
    programs: &dyn Programs,
    who: &str,
    out: &mut (dyn Write + Send),
) -> Result<(), Failure> {
    let account = accounts.find(who)?.clone();
    let home = accounts.home(&account.name);
    if home.exists() {
        // Signed out where the program can; the home goes either way.
        let _ = programs.logout(account.backend, &home);
        std::fs::remove_dir_all(&home)
            .map_err(|e| Failure::from(format!("{}: {e}", home.display())))?;
    }
    accounts.remove(&account.name);
    save(accounts)?;
    say!(out, "{} is signed out and gone", account.label());
    Ok(())
}

fn make_home(home: &Path) -> Result<(), Failure> {
    use std::os::unix::fs::DirBuilderExt as _;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(home)
        .map_err(|e| Failure::from(format!("{}: {e}", home.display())))
}

/// `viy login` (kb d204, d205): signs the default ChatGPT profile in, or
/// adds one when there is none; with `status`, says who it is.
pub(crate) fn login_default(
    state_dir: &Path,
    programs: &dyn Programs,
    device_auth: bool,
    status: bool,
    out: &mut (dyn Write + Send),
) -> Result<(), Failure> {
    let mut accounts = load(state_dir)?;
    let default = accounts
        .default_for(Backend::Chatgpt)
        .map(|a| a.name.clone());
    if status {
        return match default {
            Some(name) => {
                let who = programs.whoami(Backend::Chatgpt, &accounts.home(&name));
                say!(out, "{name}: {}", state(&who));
                match who {
                    Ok(Some(_)) => Ok(()),
                    _ => Err(Failure::silent(1)),
                }
            }
            None => {
                say!(
                    out,
                    "no ChatGPT profile: viy profile add chatgpt <email> signs one in"
                );
                Err(Failure::silent(1))
            }
        };
    }
    let name = match default {
        Some(name) => name,
        None => {
            let name = accounts.next_name(Backend::Chatgpt);
            accounts.insert(Account {
                name: name.clone(),
                backend: Backend::Chatgpt,
                email: String::new(),
                plan: None,
            })?;
            name
        }
    };
    sign_in(&mut accounts, programs, &name, device_auth, out)?;
    say!(
        out,
        "/backend {name} in a chat sends its turns to ChatGPT (viy logout signs out)"
    );
    Ok(())
}

/// `viy logout`: signs the default ChatGPT profile out; the profile stays.
pub(crate) fn logout_default(
    state_dir: &Path,
    programs: &dyn Programs,
    out: &mut (dyn Write + Send),
) -> Result<(), Failure> {
    let accounts = load(state_dir)?;
    let name = accounts
        .default_for(Backend::Chatgpt)
        .map(|a| a.name.clone())
        .ok_or("no ChatGPT profile to sign out of")?;
    programs.logout(Backend::Chatgpt, &accounts.home(&name))?;
    say!(out, "{name} is signed out (viy login signs in again)");
    Ok(())
}

#[cfg(test)]
#[path = "profile_tests.rs"]
mod tests;
