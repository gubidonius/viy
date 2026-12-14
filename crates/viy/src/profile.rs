//! `viy profile` (kb d205, d207, d208, d210): the accounts a chat picks
//! with `/backend` and `/profile`, each known by its backend and email
//! (`claude me@x.com`) and nothing else. Each has a home of its own;
//! signing in and out is the backend's own program's (`codex login`,
//! `claude auth login`), run in that home at the terminal, and who is
//! signed in is what that program reports. viy never reads the sign-in
//! itself.
//!
//! abliteration.ai has no sign-in: a profile there is a project API key,
//! made in its console, which has no end date. `add` takes one, typed
//! hidden, checks it with the (unbilled) balance, and keeps it in the tok
//! vault as an open entry, which takes the vault's PIN once; or takes an
//! open entry the vault holds already (`--vault`). The home names the
//! entry; the key is in no file. abliteration.ai does not say whose a key
//! is, so the email is the profile's name as given.

use std::io::Write;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::OnceLock;

use clap::Args;
use clap::Subcommand;
use clap_complete::engine::ArgValueCandidates;
use clap_complete::engine::CompletionCandidate;
use viy_config::Config;
use viy_config::Paths;
use viy_config::accounts::Account;
use viy_config::accounts::Accounts;
use viy_config::accounts::Backend;
use viy_config::vault::Tok;
use viy_http::HttpClient;
use viy_http::ReqwestHttp;

use crate::Failure;
use crate::private_browser::PrivateBrowser;

/// `viy profile`.
#[derive(Debug, Args)]
pub struct ProfileArgs {
    #[command(subcommand)]
    pub action: Option<ProfileAction>,
}

/// The backends a profile can be on.
const BACKENDS: [&str; 3] = ["chatgpt", "claude", "abliteration"];

#[derive(Debug, Subcommand)]
pub enum ProfileAction {
    /// Sign in to an account and add it (again: sign in again if it has to).
    Add {
        #[arg(value_parser = BACKENDS)]
        backend: String,
        #[arg(add = ArgValueCandidates::new(email_candidates))]
        email: String,
        #[arg(
            long,
            help = "ChatGPT: sign in with a code shown here, in a browser anywhere"
        )]
        device_auth: bool,
        #[arg(
            long,
            value_name = "TOK_ENTRY",
            help = "abliteration.ai: take the API key from this open tok entry instead of a new one"
        )]
        vault: Option<String>,
        /// A chat's `/profile add` runs it, and goes to the profile itself.
        #[arg(long, hide = true)]
        in_chat: bool,
    },
    /// Sign in to a profile again (abliteration.ai: give it a new key).
    Login {
        #[arg(value_parser = BACKENDS)]
        backend: String,
        #[arg(add = ArgValueCandidates::new(email_candidates))]
        email: String,
        #[arg(
            long,
            help = "ChatGPT: sign in with a code shown here, in a browser anywhere"
        )]
        device_auth: bool,
        #[arg(
            long,
            value_name = "TOK_ENTRY",
            help = "abliteration.ai: take the API key from this open tok entry instead of a new one"
        )]
        vault: Option<String>,
    },
    /// Sign out of a profile and delete it.
    Remove {
        #[arg(value_parser = BACKENDS)]
        backend: String,
        #[arg(add = ArgValueCandidates::new(email_candidates))]
        email: String,
    },
    /// Make a profile the one /backend <backend> takes in a chat.
    Default {
        #[arg(value_parser = BACKENDS)]
        backend: String,
        #[arg(add = ArgValueCandidates::new(email_candidates))]
        email: String,
    },
}

/// The profiles' emails, for the shell's completion, each with the
/// backends it is on.
fn email_candidates() -> Vec<CompletionCandidate> {
    let Some(accounts) = Paths::from_env()
        .ok()
        .and_then(|paths| Accounts::load(&paths.state_dir()).ok())
    else {
        return Vec::new();
    };
    let mut emails: Vec<(String, Vec<&str>)> = Vec::new();
    for a in accounts.all() {
        match emails.iter_mut().find(|(e, _)| *e == a.email) {
            Some((_, on)) => on.push(a.backend.name()),
            None => emails.push((a.email.clone(), vec![a.backend.name()])),
        }
    }
    emails
        .into_iter()
        .map(|(email, on)| CompletionCandidate::new(email).help(Some(on.join(", ").into())))
        .collect()
}

/// Who a home is signed in as, as its program reports it.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Whoami {
    pub email: Option<String>,
    pub plan: Option<String>,
    /// When the sign-in ends, as said to the user, when known.
    pub ends: Option<String>,
    /// It has ended, or ends soon enough to sign in again now.
    pub renew: bool,
    /// What is left to spend, in USD (abliteration.ai).
    pub balance: Option<f64>,
}

/// How `add` and `login` sign in: their flags.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct How {
    /// ChatGPT: a code shown at the terminal.
    pub device_auth: bool,
    /// abliteration.ai: the open tok entry that holds the key.
    pub vault: Option<String>,
    /// A chat's `/profile add` runs it: what it asks for hidden comes on
    /// stdin ([`viy_agent::chat::route::SECRET_ASK`]).
    pub in_chat: bool,
}

/// `/profile`'s values for the chat's slash popup (kb d208): the emails
/// of the profiles on the backend the chat is on, and `add `; nothing on
/// the pod. The popup asks only while a `/profile` argument is typed, so
/// the list is read each time (a file's mtime can miss a second write in
/// the same clock tick).
pub(crate) fn profile_values(
    state_dir: PathBuf,
) -> impl Fn(&str, Option<&str>) -> Vec<String> + Send + Sync + 'static {
    move |command, backend| {
        let Some(backend) = backend
            .filter(|_| command == "profile")
            .and_then(Backend::parse)
        else {
            return Vec::new();
        };
        let mut values: Vec<String> = Accounts::load(&state_dir)
            .map(|a| a.on(backend).map(|a| a.email.clone()).collect())
            .unwrap_or_default();
        values.push("add ".into());
        values
    }
}

/// The backends' own programs (a test's fake in tests).
pub(crate) trait Programs {
    /// The backend's sign-in, in `home`, at the terminal.
    fn login(&self, backend: Backend, home: &Path, email: &str, how: &How) -> Result<(), Failure>;
    fn logout(&self, backend: Backend, home: &Path) -> Result<(), Failure>;
    /// What to know before the sign-in opens the browser.
    fn sign_in_note(&self, backend: Backend, email: &str) -> Option<String>;
    /// Who `home` is signed in as; `None` when it is not.
    fn whoami(&self, backend: Backend, home: &Path) -> Result<Option<Whoami>, String>;
}

/// Codex and Claude Code, as CODEX_BIN and CLAUDE_BIN name them, and
/// abliteration.ai's API with the tok vault.
pub(crate) struct Installed {
    codex: PathBuf,
    claude: PathBuf,
    /// Where `claude auth status` runs, as the route runs Claude Code;
    /// `None`: the route's own folder.
    claude_run: Option<PathBuf>,
    /// The default browser's private window, once looked up (kb d207).
    private: OnceLock<Option<PrivateBrowser>>,
    tok: Tok,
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
            private: OnceLock::new(),
            tok: Tok::from_env(),
        }
    }

    fn private(&self) -> Option<&PrivateBrowser> {
        self.private
            .get_or_init(PrivateBrowser::default_browser)
            .as_ref()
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

    /// abliteration.ai's API on the network.
    fn network() -> Result<Arc<dyn HttpClient>, String> {
        Ok(Arc::new(ReqwestHttp::new().map_err(|e| e.to_string())?))
    }

    /// Opens abliteration.ai's console where a key for `email` is made: in
    /// a private window, so the browser's own sign-in there is not taken.
    fn open_console(&self, email: &str) {
        let opened = self
            .private()
            .is_some_and(|browser| browser.open(viy_abliteration::CONSOLE).is_ok());
        let window = match self.private() {
            Some(browser) if opened => format!("opens in a private {} window", browser.name),
            _ => format!("is at {}", viy_abliteration::CONSOLE),
        };
        say_now(&format!(
            "abliteration.ai's console {window}: sign in there as {email}, make an API key \
             (API keys, Create), and paste it here. It has no end date; {}.",
            where_the_key_is_kept(self.tok.installed())
        ));
    }
}

/// Where [`take_key`] keeps a new abliteration.ai key, as the console note
/// says it before the key is asked for (kb d213).
fn where_the_key_is_kept(tok_installed: bool) -> &'static str {
    if tok_installed {
        "viy keeps it in the tok vault, readable without the PIN, which takes the PIN once"
    } else {
        "viy keeps it in the profile's folder, where only you can read it"
    }
}

/// A line at the terminal (or, in a chat's `/profile add`, a notice).
fn say_now(line: &str) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}

/// What `prompt` is answered with, not shown: typed at the terminal with
/// echo off, or, in a chat, asked in its hidden-input box and read from
/// stdin. An empty answer is none.
fn ask_hidden(prompt: &str, in_chat: bool) -> Result<String, Failure> {
    let answer = if in_chat {
        say_now(&format!("{}{prompt}", viy_agent::chat::route::SECRET_ASK));
        let mut line = String::new();
        std::io::stdin()
            .read_line(&mut line)
            .map_err(|e| Failure::from(e.to_string()))?;
        line
    } else {
        read_hidden(prompt).map_err(|e| Failure::from(format!("no terminal to type it in: {e}")))?
    };
    let answer = answer.trim().to_string();
    if answer.is_empty() {
        return Err("nothing was given: nothing was added".into());
    }
    Ok(answer)
}

/// A line typed at the terminal with echo off.
fn read_hidden(prompt: &str) -> std::io::Result<String> {
    use std::io::BufRead as _;
    use std::os::fd::AsRawFd as _;
    let tty = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/tty")?;
    let fd = tty.as_raw_fd();
    let mut was = std::mem::MaybeUninit::<libc::termios>::uninit();
    // SAFETY: tcgetattr fills `was` on success, checked before it is read.
    if unsafe { libc::tcgetattr(fd, was.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: initialised by the successful tcgetattr above.
    let was = unsafe { was.assume_init() };
    let mut quiet = was;
    quiet.c_lflag &= !libc::ECHO;
    quiet.c_lflag |= libc::ECHONL;
    (&tty).write_all(prompt.as_bytes())?;
    (&tty).flush()?;
    // SAFETY: a termios got from this fd, with echo off.
    if unsafe { libc::tcsetattr(fd, libc::TCSAFLUSH, &quiet) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    let mut line = String::new();
    let read = std::io::BufReader::new(&tty).read_line(&mut line);
    // SAFETY: puts back what tcgetattr gave.
    unsafe { libc::tcsetattr(fd, libc::TCSAFLUSH, &was) };
    read?;
    Ok(line)
}

/// Where abliteration.ai keys are checked and kept (tok, when installed).
pub(crate) struct Keys<'a> {
    pub tok: &'a Tok,
    pub http: Arc<dyn HttpClient>,
    /// The API, without `/v1`.
    pub base: &'a str,
}

/// Gives the abliteration.ai profile in `home` its key (kb d210, d213): the
/// open tok entry `how.vault` names, else a new key asked for (`ask`),
/// checked against the API (the balance, not billed) and kept in the vault
/// as `abliteration-<email>` with the PIN asked for next; the home then
/// names the entry. Where tok is not installed, the home holds the key
/// itself and no PIN is asked. A key the API refuses is not kept.
pub(crate) fn take_key(
    home: &Path,
    email: &str,
    how: &How,
    keys: &Keys<'_>,
    ask: &mut dyn FnMut(&str) -> Result<String, Failure>,
    say: &mut dyn FnMut(&str),
) -> Result<(), Failure> {
    let home = viy_abliteration::Home::new(home);
    let tok = keys.tok;
    let check = |key: String| -> Result<f64, Failure> {
        let api = viy_abliteration::Api::new(
            Arc::clone(&keys.http),
            keys.base,
            Arc::new(move || Ok(key.clone())),
            format!("viy profile login abliteration {email}"),
        );
        runtime()?
            .block_on(api.balance())
            .map_err(|f| Failure::from(format!("{}: nothing was kept", f.message)))
    };
    let noted = |e: std::io::Error| Failure::from(format!("{}: {e}", home.key_file().display()));
    if let Some(name) = &how.vault {
        let key = tok.open_token(name)?;
        let left = check(key)?;
        home.set_vault(name).map_err(noted)?;
        say(&format!(
            "abliteration.ai takes the key in {name}: ${left:.2} left"
        ));
        return Ok(());
    }
    let key = ask(&format!(
        "abliteration.ai API key for {email} (ak_..., not shown): "
    ))?;
    if !key.starts_with(viy_abliteration::KEY_PREFIX) || key.contains(char::is_whitespace) {
        return Err(format!(
            "that is not an abliteration.ai project API key (one starts with {}): nothing was \
             kept",
            viy_abliteration::KEY_PREFIX
        )
        .into());
    }
    let left = check(key.clone())?;
    say(&format!("abliteration.ai takes the key: ${left:.2} left"));
    if !tok.installed() {
        home.set_key(&key).map_err(noted)?;
        say(&format!(
            "kept in {}, which only you can read",
            home.key_file().display()
        ));
        return Ok(());
    }
    let pin = ask("tok PIN, to keep the key in the vault (not shown): ")?;
    let name = viy_abliteration::vault_name(email);
    tok.add(&name, &key, true, &pin)
        .map_err(|why| Failure::from(format!("tok: {why}: nothing was kept")))?;
    home.set_vault(&name).map_err(noted)?;
    say(&format!(
        "kept in the vault as {name} (open: viy reads it without the PIN)"
    ));
    Ok(())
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
    fn login(&self, backend: Backend, home: &Path, email: &str, how: &How) -> Result<(), Failure> {
        match backend {
            Backend::Abliteration => {
                if how.vault.is_none() {
                    self.open_console(email);
                }
                let keys = Keys {
                    tok: &self.tok,
                    http: Self::network()?,
                    base: viy_abliteration::BASE,
                };
                take_key(
                    home,
                    email,
                    how,
                    &keys,
                    &mut |prompt| ask_hidden(prompt, how.in_chat),
                    &mut |line| say_now(line),
                )
            }
            Backend::Chatgpt => {
                let mut args = vec!["login".to_string()];
                if how.device_auth {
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
                // claude.ai signs in as the browser's own account without
                // asking: Claude Code opens it with $BROWSER, here a private
                // window, where the user chooses (kb d207, f220).
                let home = self.claude_home(home);
                let opener = match self.private() {
                    Some(browser) => Some(
                        browser
                            .opener(&home.dir)
                            .map_err(|e| Failure::from(format!("{}: {e}", home.dir.display())))?,
                    ),
                    None => None,
                };
                let done = claude_with(&home, &args, opener.as_deref());
                if let Some(opener) = opener {
                    let _ = std::fs::remove_file(opener);
                }
                done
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
            Backend::Abliteration => {
                // The key is not viy's to revoke, nor the entry (it may be
                // another's) to delete: the home only forgets which it was,
                // or the key it held.
                let home = viy_abliteration::Home::new(home);
                if let Ok(Some(name)) = home.vault() {
                    say_now(&format!(
                        "The key stays in the vault as {name} and works until it is revoked in \
                         abliteration.ai's console ({}); tok rm {name} --pin=<PIN> takes it out \
                         of the vault.",
                        viy_abliteration::CONSOLE
                    ));
                } else if home.has_key().unwrap_or(false) {
                    say_now(&format!(
                        "The key works until it is revoked in abliteration.ai's console ({}).",
                        viy_abliteration::CONSOLE
                    ));
                }
                home.forget_key()
                    .map_err(|e| Failure::from(format!("{}: {e}", home.key_file().display())))
            }
        }
    }

    fn sign_in_note(&self, backend: Backend, email: &str) -> Option<String> {
        if backend != Backend::Claude {
            return None;
        }
        Some(match self.private() {
            Some(browser) => format!(
                "claude.ai opens in a private {} window, so the account the browser is \
                 signed in to is not taken: sign in there as {email}. (A private window \
                 left open shares its sign-in: close those first.)",
                browser.name
            ),
            None => format!(
                "A browser already signed in to claude.ai signs in as that account without \
                 asking: to sign in as {email}, close the tab that opens and open the link \
                 Claude Code prints in a private window."
            ),
        })
    }

    fn whoami(&self, backend: Backend, home: &Path) -> Result<Option<Whoami>, String> {
        match backend {
            Backend::Chatgpt => {
                let signed = runtime()?.block_on(viy_codex::signed_in(&self.codex_home(home)))?;
                Ok(signed.map(|s| Whoami {
                    email: s.email,
                    plan: s.plan,
                    ..Whoami::default()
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
                        balance: None,
                    }
                }))
            }
            Backend::Abliteration => {
                let home = viy_abliteration::Home::new(home);
                if !home.has_key().map_err(|e| e.to_string())? {
                    return Ok(None);
                }
                let tok = self.tok.clone();
                let api = viy_abliteration::Api::new(
                    Self::network()?,
                    viy_abliteration::BASE,
                    Arc::new(move || home.key(&tok)),
                    "viy profile login abliteration",
                );
                match runtime()?.block_on(api.balance()) {
                    Ok(left) => Ok(Some(Whoami {
                        balance: Some(left),
                        ..Whoami::default()
                    })),
                    // No key in the vault, or one the API refuses.
                    Err(f) if f.status == 401 => Ok(None),
                    Err(f) => Err(f.message),
                }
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
    claude_with(home, args, None)
}

/// [`claude`], opening pages with `browser` when given.
fn claude_with(
    home: &viy_claude::Home,
    args: &[String],
    browser: Option<&Path>,
) -> Result<(), Failure> {
    home.prepare()
        .map_err(|e| Failure::from(format!("{}: {e}", home.dir.display())))?;
    let mut cmd = home.cli(args);
    if let Some(browser) = browser {
        cmd.env("BROWSER", browser);
    }
    let status = cmd.status().map_err(|e| {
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
    let backends = format!("backend: {}", Backend::names(", "));
    let backend = |name: &str| Backend::parse(name).ok_or(backends.as_str());
    match &args.action {
        None => list(&mut accounts, programs, out),
        Some(ProfileAction::Add {
            backend: b,
            email,
            device_auth,
            vault,
            in_chat,
        }) => {
            let how = How {
                device_auth: *device_auth,
                vault: vault.clone(),
                in_chat: *in_chat,
            };
            add(&mut accounts, programs, backend(b)?, email, &how, out)
        }
        Some(ProfileAction::Login {
            backend: b,
            email,
            device_auth,
            vault,
        }) => {
            let account = accounts.find(backend(b)?, email)?.clone();
            let how = How {
                device_auth: *device_auth,
                vault: vault.clone(),
                in_chat: false,
            };
            sign_in(&mut accounts, programs, &account, &how, out)
        }
        Some(ProfileAction::Remove { backend: b, email }) => {
            let account = accounts.find(backend(b)?, email)?.clone();
            remove(&mut accounts, programs, &account, out)
        }
        Some(ProfileAction::Default { backend: b, email }) => {
            let b = backend(b)?;
            accounts.set_default(b, email)?;
            save(&accounts)?;
            let email = accounts.find(b, email)?.email.clone();
            say!(out, "/backend {} takes {email} now", b.name());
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

/// What `account`'s sign-in says: `signed in`, and when it ends; for a
/// key, whether it works and what is left to spend.
fn state(account: &Account, who: &Result<Option<Whoami>, String>) -> String {
    if account.backend.takes_a_key() {
        return match who {
            Ok(Some(w)) => match w.balance {
                Some(left) => format!("key works, ${left:.2} left"),
                None => "key works".into(),
            },
            Ok(None) => format!(
                "no working key (viy profile login {} gives it one)",
                account.id()
            ),
            Err(why) => format!("unknown: {why}"),
        };
    }
    match who {
        Ok(Some(w)) => {
            if let Some(other) = &w.email
                && !other.eq_ignore_ascii_case(&account.email)
            {
                return format!(
                    "signed in as {other}, not as this profile (viy profile login {} signs \
                     in again)",
                    account.id()
                );
            }
            let mut said = "signed in".to_string();
            if let Some(ends) = &w.ends {
                said.push_str(&format!(", {ends}"));
            }
            if w.renew {
                said.push_str(&format!(" (viy profile login {} renews it)", account.id()));
            }
            said
        }
        Ok(None) => format!("signed out (viy profile login {} signs in)", account.id()),
        Err(why) => format!("unknown: {why}"),
    }
}

/// `viy profile`: every account, its plan, its sign-in, the defaults.
fn list(
    accounts: &mut Accounts,
    programs: &dyn Programs,
    out: &mut (dyn Write + Send),
) -> Result<(), Failure> {
    if accounts.all().is_empty() {
        say!(
            out,
            "no profiles: viy profile add {} <email> adds one",
            Backend::names("|")
        );
        return Ok(());
    }
    let all: Vec<Account> = accounts.all().to_vec();
    let mut states = Vec::new();
    let mut learned = false;
    for a in &all {
        let who = programs.whoami(a.backend, &accounts.home(a));
        if let Ok(Some(w)) = &who
            && w.email
                .as_deref()
                .is_none_or(|e| e.eq_ignore_ascii_case(&a.email))
            && a.plan != w.plan
        {
            accounts.update(a.backend, &a.email, w.plan.clone());
            learned = true;
        }
        states.push(state(a, &who));
    }
    if learned {
        save(accounts)?;
    }
    let width = all.iter().map(|a| a.email.len()).max().unwrap_or(0);
    let plan_width = accounts
        .all()
        .iter()
        .map(|a| a.plan.as_deref().unwrap_or("").len())
        .max()
        .unwrap_or(0);
    let backend_width = all
        .iter()
        .map(|a| a.backend.name().len())
        .max()
        .unwrap_or(0);
    for (a, state) in accounts.all().iter().zip(states) {
        let mark = if accounts.is_default(a) { "*" } else { " " };
        let mut row = format!(
            "{mark} {:<backend_width$}  {:<width$}",
            a.backend.name(),
            a.email
        );
        if plan_width > 0 {
            let plan = a.plan.as_deref().unwrap_or("");
            row.push_str(&format!("  {plan:<plan_width$}"));
        }
        say!(out, "{row}  {state}");
    }
    say!(out, "(* what /backend <backend> takes)");
    Ok(())
}

fn add(
    accounts: &mut Accounts,
    programs: &dyn Programs,
    backend: Backend,
    email: &str,
    how: &How,
    out: &mut (dyn Write + Send),
) -> Result<(), Failure> {
    if let Some(known) = accounts.get(backend, email).cloned() {
        let who = programs.whoami(backend, &accounts.home(&known));
        if let Ok(Some(w)) = &who
            && !w.renew
            && w.email
                .as_deref()
                .is_none_or(|e| e.eq_ignore_ascii_case(&known.email))
        {
            say!(out, "{} is {}", known.id(), state(&known, &who));
            return Ok(());
        }
        return sign_in(accounts, programs, &known, how, out);
    }
    accounts.insert(Account {
        backend,
        email: email.to_string(),
        plan: None,
    })?;
    let account = accounts
        .get(backend, email)
        .cloned()
        .ok_or("no such profile")?;
    let home = accounts.home(&account);
    let undo = |accounts: &mut Accounts| {
        accounts.remove(backend, &account.email);
        let _ = std::fs::remove_dir_all(&home);
    };
    if let Some(note) = programs.sign_in_note(backend, &account.email) {
        say!(out, "{note}");
    }
    if let Err(f) =
        make_home(&home).and_then(|()| programs.login(backend, &home, &account.email, how))
    {
        undo(accounts);
        return Err(f);
    }
    match check(accounts, programs, &account) {
        Ok(said) => {
            save(accounts)?;
            if how.in_chat {
                say!(out, "{said}");
            } else {
                say!(
                    out,
                    "{said}: in a chat on {}, /profile {} sends the turns there",
                    backend.title(),
                    account.email
                );
            }
            Ok(())
        }
        Err(f) => {
            let _ = programs.logout(backend, &home);
            undo(accounts);
            Err(f)
        }
    }
}

/// Signs `account` in again and checks it is still the same account.
fn sign_in(
    accounts: &mut Accounts,
    programs: &dyn Programs,
    account: &Account,
    how: &How,
    out: &mut (dyn Write + Send),
) -> Result<(), Failure> {
    let home = accounts.home(account);
    make_home(&home)?;
    if let Some(note) = programs.sign_in_note(account.backend, &account.email) {
        say!(out, "{note}");
    }
    programs.login(account.backend, &home, &account.email, how)?;
    match check(accounts, programs, account) {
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

/// After a sign-in: the home must be signed in as `account`'s email.
/// Notes the plan the account reported.
fn check(
    accounts: &mut Accounts,
    programs: &dyn Programs,
    account: &Account,
) -> Result<String, Failure> {
    let who = programs.whoami(account.backend, &accounts.home(account));
    let w = match &who {
        Ok(Some(w)) => w.clone(),
        Ok(None) if account.backend.takes_a_key() => {
            return Err("the key does not work: nothing was added".into());
        }
        Ok(None) => return Err("the sign-in did not finish: nothing was added".into()),
        // Signed in, but the program cannot say as whom: take the email
        // given.
        Err(_) => Whoami::default(),
    };
    if let Some(other) = &w.email
        && !other.eq_ignore_ascii_case(&account.email)
    {
        return Err(format!(
            "you signed in as {other}, not {}: signed out again (viy profile add {} \
             {other} adds that account)",
            account.email,
            account.backend.name()
        )
        .into());
    }
    accounts.update(account.backend, &account.email, w.plan.clone());
    Ok(format!(
        "{}: {}",
        account.id(),
        state(account, &Ok(Some(w)))
    ))
}

fn remove(
    accounts: &mut Accounts,
    programs: &dyn Programs,
    account: &Account,
    out: &mut (dyn Write + Send),
) -> Result<(), Failure> {
    let home = accounts.home(account);
    if home.exists() {
        // Signed out where the program can; the home goes either way.
        let _ = programs.logout(account.backend, &home);
        std::fs::remove_dir_all(&home)
            .map_err(|e| Failure::from(format!("{}: {e}", home.display())))?;
    }
    accounts.remove(account.backend, &account.email);
    save(accounts)?;
    say!(out, "{} is signed out and gone", account.id());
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

/// `viy login` (kb d204, d205): signs the default ChatGPT profile in
/// again; with `status`, says whether it is.
pub(crate) fn login_default(
    state_dir: &Path,
    programs: &dyn Programs,
    device_auth: bool,
    status: bool,
    out: &mut (dyn Write + Send),
) -> Result<(), Failure> {
    let mut accounts = load(state_dir)?;
    let Some(account) = accounts.default_for(Backend::Chatgpt).cloned() else {
        say!(
            out,
            "no ChatGPT profile: viy profile add chatgpt <email> signs one in"
        );
        return Err(Failure::silent(1));
    };
    if status {
        let who = programs.whoami(Backend::Chatgpt, &accounts.home(&account));
        say!(out, "{}: {}", account.id(), state(&account, &who));
        return match who {
            Ok(Some(_)) => Ok(()),
            _ => Err(Failure::silent(1)),
        };
    }
    let how = How {
        device_auth,
        ..How::default()
    };
    sign_in(&mut accounts, programs, &account, &how, out)?;
    say!(
        out,
        "/backend chatgpt in a chat sends its turns to ChatGPT (viy logout signs out)"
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
    let account = accounts
        .default_for(Backend::Chatgpt)
        .cloned()
        .ok_or("no ChatGPT profile to sign out of")?;
    programs.logout(Backend::Chatgpt, &accounts.home(&account))?;
    say!(
        out,
        "{} is signed out (viy login signs in again)",
        account.id()
    );
    Ok(())
}

#[cfg(test)]
#[path = "profile_tests.rs"]
mod tests;
