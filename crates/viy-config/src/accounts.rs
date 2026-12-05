//! Subscription accounts, the profiles `viy profile` manages and `/backend`
//! picks (kb d205). An account is one signed-in subscription on one
//! backend, with a home folder of its own that the backend's program uses
//! as its config folder (CODEX_HOME, CLAUDE_CONFIG_DIR): its sign-in lives
//! there, kept by that program, and is never read here. The list is
//! `accounts.json` in viy's state folder; the homes are
//! `accounts/<name>/` beside it.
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
}

impl Backend {
    pub const ALL: [Self; 2] = [Self::Chatgpt, Self::Claude];

    /// As typed and kept: `chatgpt`, `claude`.
    pub fn name(self) -> &'static str {
        match self {
            Self::Chatgpt => "chatgpt",
            Self::Claude => "claude",
        }
    }

    /// As said to the user.
    pub fn title(self) -> &'static str {
        match self {
            Self::Chatgpt => "ChatGPT",
            Self::Claude => "Claude",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|b| b.name().eq_ignore_ascii_case(text.trim()))
    }
}

/// One signed-in subscription.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    /// What `/backend` and `viy profile` call it: `claude2`.
    pub name: String,
    pub backend: Backend,
    /// The email the account reported when it was signed in to; empty
    /// until known.
    #[serde(default)]
    pub email: String,
    /// The plan the account reported (`plus`, `max`), when it did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<String>,
}

impl Account {
    /// `claude2 (you@example.com, max)`.
    pub fn label(&self) -> String {
        let mut said: Vec<&str> = Vec::new();
        if !self.email.is_empty() {
            said.push(&self.email);
        }
        if let Some(plan) = &self.plan {
            said.push(plan);
        }
        if said.is_empty() {
            self.name.clone()
        } else {
            format!("{} ({})", self.name, said.join(", "))
        }
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct List {
    #[serde(default)]
    accounts: Vec<Account>,
    /// Backend name -> the account `/backend <backend>` takes.
    #[serde(default)]
    defaults: BTreeMap<String, String>,
}

/// The accounts, as `accounts.json` keeps them.
#[derive(Debug)]
pub struct Accounts {
    state_dir: PathBuf,
    list: List,
}

/// The folder name the ChatGPT route had before accounts (kb d204).
const LEGACY_CODEX_HOME: &str = "codex";

impl Accounts {
    pub fn file(state_dir: &Path) -> PathBuf {
        state_dir.join("accounts.json")
    }

    /// The list in `state_dir` (empty when there is none). The ChatGPT
    /// route's one home from before accounts becomes the first ChatGPT
    /// account, signed in as it was.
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
        let mut accounts = Self {
            state_dir: state_dir.to_path_buf(),
            list,
        };
        accounts.adopt_legacy_home()?;
        Ok(accounts)
    }

    fn adopt_legacy_home(&mut self) -> io::Result<()> {
        let legacy = self.state_dir.join(LEGACY_CODEX_HOME);
        if !legacy.join("auth.json").exists() {
            return Ok(());
        }
        let name = self.next_name(Backend::Chatgpt);
        let home = self.home(&name);
        if home.exists() {
            return Ok(());
        }
        if let Some(parent) = home.parent() {
            make_private_dir(parent)?;
        }
        std::fs::rename(&legacy, &home)?;
        self.list.accounts.push(Account {
            name,
            backend: Backend::Chatgpt,
            email: String::new(),
            plan: None,
        });
        self.save()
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
    pub fn home(&self, name: &str) -> PathBuf {
        Self::home_in(&self.state_dir, name)
    }

    /// The home of the account `name` in `state_dir`.
    pub fn home_in(state_dir: &Path, name: &str) -> PathBuf {
        state_dir.join("accounts").join(name)
    }

    pub fn get(&self, name: &str) -> Option<&Account> {
        self.list.accounts.iter().find(|a| a.name == name)
    }

    /// The account named `key`, or the one signed in as the email `key`.
    pub fn find(&self, key: &str) -> Result<&Account, String> {
        let key = key.trim();
        if let Some(a) = self
            .list
            .accounts
            .iter()
            .find(|a| a.name.eq_ignore_ascii_case(key))
        {
            return Ok(a);
        }
        let by_email: Vec<&Account> = self
            .list
            .accounts
            .iter()
            .filter(|a| !a.email.is_empty() && a.email.eq_ignore_ascii_case(key))
            .collect();
        match by_email.as_slice() {
            [one] => Ok(one),
            [] => Err(format!("no profile {key} (viy profile lists them)")),
            several => Err(format!(
                "{key} is {}: name one",
                several
                    .iter()
                    .map(|a| a.name.as_str())
                    .collect::<Vec<_>>()
                    .join(" and ")
            )),
        }
    }

    /// What `/backend <key>` means: an account by name or email, else a
    /// backend's default account.
    pub fn resolve(&self, key: &str) -> Result<&Account, String> {
        match self.find(key) {
            Ok(a) => Ok(a),
            Err(why) => match Backend::parse(key) {
                Some(backend) => self.default_for(backend).ok_or_else(|| {
                    format!(
                        "no {} profile: viy profile add {} <email> signs one in",
                        backend.title(),
                        backend.name()
                    )
                }),
                None => Err(why),
            },
        }
    }

    /// The account a backend's name stands for: the one made default, else
    /// its first.
    pub fn default_for(&self, backend: Backend) -> Option<&Account> {
        self.list
            .defaults
            .get(backend.name())
            .and_then(|name| self.get(name))
            .filter(|a| a.backend == backend)
            .or_else(|| self.list.accounts.iter().find(|a| a.backend == backend))
    }

    pub fn is_default(&self, name: &str) -> bool {
        self.get(name)
            .and_then(|a| self.default_for(a.backend))
            .is_some_and(|d| d.name == name)
    }

    /// The name a new account gets: the backend's name, then with 2, 3...
    pub fn next_name(&self, backend: Backend) -> String {
        let base = backend.name();
        (1..)
            .map(|n| {
                if n == 1 {
                    base.to_string()
                } else {
                    format!("{base}{n}")
                }
            })
            .find(|name| self.get(name).is_none() && !self.home(name).exists())
            .unwrap_or_else(|| base.to_string())
    }

    pub fn insert(&mut self, account: Account) -> Result<(), String> {
        valid_name(&account.name)?;
        if self.get(&account.name).is_some() {
            return Err(format!("there is a profile {} already", account.name));
        }
        self.list.accounts.push(account);
        Ok(())
    }

    /// Notes what the account reported at sign-in.
    pub fn update(&mut self, name: &str, email: &str, plan: Option<String>) {
        if let Some(a) = self.list.accounts.iter_mut().find(|a| a.name == name) {
            a.email = email.to_string();
            a.plan = plan;
        }
    }

    /// Takes the account off the list (its home stays: the caller signs
    /// out and removes it).
    pub fn remove(&mut self, name: &str) -> Option<Account> {
        let at = self.list.accounts.iter().position(|a| a.name == name)?;
        self.list.defaults.retain(|_, n| n != name);
        Some(self.list.accounts.remove(at))
    }

    /// Renames the account and moves its home.
    pub fn rename(&mut self, old: &str, new: &str) -> Result<(), String> {
        valid_name(new)?;
        if self.get(old).is_none() {
            return Err(format!("no profile {old} (viy profile lists them)"));
        }
        if self.get(new).is_some() || self.home(new).exists() {
            return Err(format!("there is a profile {new} already"));
        }
        let (from, to) = (self.home(old), self.home(new));
        if from.exists() {
            std::fs::rename(&from, &to).map_err(|e| format!("{}: {e}", from.display()))?;
        }
        for a in &mut self.list.accounts {
            if a.name == old {
                a.name = new.to_string();
            }
        }
        for n in self.list.defaults.values_mut() {
            if n == old {
                *n = new.to_string();
            }
        }
        Ok(())
    }

    /// Makes the account the one its backend's name stands for.
    pub fn set_default(&mut self, name: &str) -> Result<Backend, String> {
        let backend = self
            .get(name)
            .map(|a| a.backend)
            .ok_or_else(|| format!("no profile {name} (viy profile lists them)"))?;
        self.list
            .defaults
            .insert(backend.name().to_string(), name.to_string());
        Ok(backend)
    }
}

/// A name `/backend` can take: lowercase letters, digits, `.`, `_`, `-`,
/// up to 32, not `pod`.
pub fn valid_name(name: &str) -> Result<(), String> {
    let ok = !name.is_empty()
        && name.len() <= 32
        && name
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "._-".contains(c));
    if !ok {
        return Err(format!(
            "{name:?}: a profile's name is up to 32 lowercase letters, digits, '.', '_' or '-'"
        ));
    }
    if name == "pod" {
        return Err("pod is the pod's: name the profile something else".into());
    }
    Ok(())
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
