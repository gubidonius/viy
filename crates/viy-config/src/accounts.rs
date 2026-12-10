//! Subscription accounts, the profiles `viy profile` manages and `/profile`
//! picks on the backend `/backend` picks (kb d205, d207, d208, d210). An
//! account is one signed-in subscription, or one pay-per-use API key, on
//! one backend, known by the backend and its email and by nothing else: no
//! name of its own, so `claude me@x.com` is always the same account. Its
//! home folder is the backend's program's config folder (CODEX_HOME,
//! CLAUDE_CONFIG_DIR): its sign-in lives there, kept by that program, and
//! is never read here; an abliteration.ai home names the tok entry that
//! holds its key, or holds the key where tok is not installed. The list is `accounts.json` in viy's state folder; the
//! homes are `accounts/<backend>/<email>/` beside it.
//!
//! (Not the model profiles of [`crate::profiles`], which pick the pod's
//! model.)

use std::collections::BTreeMap;
use std::io;
use std::path::Path;
use std::path::PathBuf;

use serde::Deserialize;
use serde::Serialize;

use crate::atomic::write_atomically;

/// Where an account's turns go.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Backend {
    /// ChatGPT, through Codex's app-server (kb d204).
    Chatgpt,
    /// Claude, through Claude Code run headless (kb d206).
    Claude,
    /// abliteration.ai's API, paid per token from a prepaid balance, with
    /// a project API key (kb d210).
    Abliteration,
}

impl Backend {
    pub const ALL: [Self; 3] = [Self::Chatgpt, Self::Claude, Self::Abliteration];

    /// As typed and kept: `chatgpt`, `claude`, `abliteration`.
    pub fn name(self) -> &'static str {
        match self {
            Self::Chatgpt => "chatgpt",
            Self::Claude => "claude",
            Self::Abliteration => "abliteration",
        }
    }

    /// As said to the user.
    pub fn title(self) -> &'static str {
        match self {
            Self::Chatgpt => "ChatGPT",
            Self::Claude => "Claude",
            Self::Abliteration => "abliteration.ai",
        }
    }

    /// Its accounts are API keys, not sign-ins: added with a key, billed
    /// per token.
    pub fn takes_a_key(self) -> bool {
        self == Self::Abliteration
    }

    /// The names, as a usage line lists them: `chatgpt|claude|abliteration`.
    pub fn names(separator: &str) -> String {
        Self::ALL.map(Self::name).join(separator)
    }

    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|b| b.name().eq_ignore_ascii_case(text.trim()))
    }
}

/// One signed-in subscription.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Account {
    pub backend: Backend,
    /// The email the account reported at sign-in, lowercase: with the
    /// backend, what the account is called.
    pub email: String,
    /// The plan the account reported (`plus`, `max`), when it did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<String>,
}

impl Account {
    /// What `viy profile` calls it: `claude me@x.com`.
    pub fn id(&self) -> String {
        format!("{} {}", self.backend.name(), self.email)
    }

    /// Whether it is `backend`'s account `email` (in any case).
    pub fn is(&self, backend: Backend, email: &str) -> bool {
        self.backend == backend && self.email.eq_ignore_ascii_case(email.trim())
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct List {
    #[serde(default)]
    accounts: Vec<Account>,
    /// Backend name -> the email of the account `/backend <backend>`
    /// takes.
    #[serde(default)]
    defaults: BTreeMap<String, String>,
}

/// The accounts, as `accounts.json` keeps them.
#[derive(Debug)]
pub struct Accounts {
    state_dir: PathBuf,
    list: List,
}

impl Accounts {
    pub fn file(state_dir: &Path) -> PathBuf {
        state_dir.join("accounts.json")
    }

    /// The list in `state_dir` (empty when there is none).
    pub fn load(state_dir: &Path) -> io::Result<Self> {
        let list = match std::fs::read_to_string(Self::file(state_dir)) {
            Ok(text) => serde_json::from_str(&text).map_err(|e| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("{}: {e}", Self::file(state_dir).display()),
                )
            })?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => List::default(),
            Err(e) => return Err(e),
        };
        Ok(Self {
            state_dir: state_dir.to_path_buf(),
            list,
        })
    }

    pub fn save(&self) -> io::Result<()> {
        make_private_dir(&self.state_dir)?;
        let text = serde_json::to_string_pretty(&self.list)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        write_atomically(&Self::file(&self.state_dir), &format!("{text}\n"))
    }

    pub fn all(&self) -> &[Account] {
        &self.list.accounts
    }

    /// The account's home folder.
    pub fn home(&self, account: &Account) -> PathBuf {
        Self::home_in(&self.state_dir, account)
    }

    /// The home of `account` in `state_dir`: `accounts/<backend>/<email>`.
    pub fn home_in(state_dir: &Path, account: &Account) -> PathBuf {
        state_dir
            .join("accounts")
            .join(account.backend.name())
            .join(account.email.to_lowercase())
    }

    pub fn get(&self, backend: Backend, email: &str) -> Option<&Account> {
        self.list.accounts.iter().find(|a| a.is(backend, email))
    }

    /// `backend`'s account `email`.
    pub fn find(&self, backend: Backend, email: &str) -> Result<&Account, String> {
        self.get(backend, email).ok_or_else(|| {
            format!(
                "no profile {} {} (viy profile lists them)",
                backend.name(),
                email.trim()
            )
        })
    }

    /// `backend`'s accounts, in the order they were added (`/profile`'s
    /// pick, kb d208).
    pub fn on(&self, backend: Backend) -> impl Iterator<Item = &Account> {
        self.list
            .accounts
            .iter()
            .filter(move |a| a.backend == backend)
    }

    /// The account a backend's name stands for: the one made default, else
    /// its first.
    pub fn default_for(&self, backend: Backend) -> Option<&Account> {
        self.list
            .defaults
            .get(backend.name())
            .and_then(|email| self.get(backend, email))
            .or_else(|| self.list.accounts.iter().find(|a| a.backend == backend))
    }

    pub fn is_default(&self, account: &Account) -> bool {
        self.default_for(account.backend)
            .is_some_and(|d| d.is(account.backend, &account.email))
    }

    /// Adds an account (its email lowercase).
    pub fn insert(&mut self, mut account: Account) -> Result<(), String> {
        account.email = valid_email(&account.email)?;
        if self.get(account.backend, &account.email).is_some() {
            return Err(format!("there is a profile {} already", account.id()));
        }
        self.list.accounts.push(account);
        Ok(())
    }

    /// Notes the plan the account reported at sign-in.
    pub fn update(&mut self, backend: Backend, email: &str, plan: Option<String>) {
        if let Some(a) = self.list.accounts.iter_mut().find(|a| a.is(backend, email)) {
            a.plan = plan;
        }
    }

    /// Takes the account off the list (its home stays: the caller signs
    /// out and removes it).
    pub fn remove(&mut self, backend: Backend, email: &str) -> Option<Account> {
        let at = self
            .list
            .accounts
            .iter()
            .position(|a| a.is(backend, email))?;
        let gone = self.list.accounts.remove(at);
        if self
            .list
            .defaults
            .get(backend.name())
            .is_some_and(|d| d.eq_ignore_ascii_case(&gone.email))
        {
            self.list.defaults.remove(backend.name());
        }
        Some(gone)
    }

    /// Makes the account the one its backend's name stands for.
    pub fn set_default(&mut self, backend: Backend, email: &str) -> Result<(), String> {
        let email = self.find(backend, email)?.email.clone();
        self.list.defaults.insert(backend.name().to_string(), email);
        Ok(())
    }
}

/// `email` as an account is kept under, lowercase: one `@` between a
/// local part and a domain of the characters emails use, nothing a path,
/// a shell or a flag would read otherwise.
pub fn valid_email(email: &str) -> Result<String, String> {
    let email = email.trim().to_lowercase();
    let ok = email.len() <= 254
        && email.split_once('@').is_some_and(|(local, domain)| {
            !local.is_empty()
                && !domain.is_empty()
                && !local.starts_with(['.', '-'])
                && !domain.starts_with(['.', '-'])
                && local
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "._+-!#$%&'*=?^`{|}~".contains(c))
                && domain
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || ".-".contains(c))
        });
    if ok {
        Ok(email)
    } else {
        Err(format!("{email:?}: an email, the account's"))
    }
}

fn make_private_dir(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt as _;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
}

#[cfg(test)]
#[path = "accounts_tests.rs"]
mod tests;
