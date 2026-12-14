//! viy's secrets: the API keys and passwords it uses, each known by the
//! name of its environment variable and kept in one place (kb d215).
//!
//! A secret's value comes from, highest first:
//!
//! - the environment, for a run under a password manager (`op run`,
//!   `aws-vault exec`) or in CI;
//! - viy's store, `secrets.json` in viy's state folder, mode 0600, which
//!   `viy secret set` writes, as do the keys viy makes for itself
//!   ([`Spec::made_by_viy`]);
//! - the global config file, where viy used to tell people to put
//!   RUNPOD_API_KEY: still read, in plain text, and `viy secret import`
//!   moves such lines into the store.
//!
//! A project's files never set one ([`crate::config`]): a project folder
//! can come from anywhere, and a secret in it ends up in git.
//!
//! The store is a plain file, as Codex keeps an API key in `auth.json` and
//! Claude Code its sign-in on Linux, not the OS keyring: `viy reap`, which
//! stops a forgotten pod from a systemd timer, has no desktop session to
//! unlock one. The state folder is hidden from the sandbox and refused to
//! the file tools, as the subscription profiles' homes beside it are.
//! Accounts (`viy profile`) keep their own sign-ins and keys in their
//! homes ([`crate::accounts`]), not here.

use std::collections::BTreeMap;
use std::fs::File;
use std::fs::OpenOptions;
use std::io;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::path::PathBuf;

use serde::Deserialize;
use serde::Serialize;

use crate::Paths;
use crate::atomic::write_atomically;
use crate::config::parse_env_file;

/// The store's file in viy's state folder.
pub const FILE: &str = "secrets.json";
/// The file whose flock serializes the store's writers.
const LOCK: &str = "secrets.lock";
/// The store's format.
const VERSION: u8 = 1;

/// A secret viy reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Spec {
    /// The environment variable's name, and the store's.
    pub name: &'static str,
    /// What it is and what viy does with it.
    pub about: &'static str,
    /// viy makes it the first time it needs it; nobody has to set it.
    pub made_by_viy: bool,
    /// A PEM file's text, of several lines, rather than one token.
    pub pem: bool,
}

/// Every secret viy reads, in the order `viy secret list` shows them.
pub const SPECS: [Spec; 8] = [
    Spec {
        name: "RUNPOD_API_KEY",
        about: "RunPod API key, read and write: creates, stops and ends your pods and volumes",
        made_by_viy: false,
        pem: false,
    },
    Spec {
        name: "NEBIUS_SERVICE_KEY",
        about: "PEM private key of the Nebius service account that nebius.json's service_key names",
        made_by_viy: false,
        pem: true,
    },
    Spec {
        name: "HF_TOKEN",
        about: "Hugging Face token, for a gated or private model; passed to the pod",
        made_by_viy: false,
        pem: false,
    },
    Spec {
        name: "TAVILY_API_KEY",
        about: "Tavily API key, for the model's web_search",
        made_by_viy: false,
        pem: false,
    },
    Spec {
        name: "ENDPOINT_API_KEY",
        about: "the key ENDPOINT_URL takes (BACKEND=openai)",
        made_by_viy: false,
        pem: false,
    },
    Spec {
        name: "RUNPOD_WATCHDOG_API_KEY",
        about: "a RunPod key for the pod's idle watchdog, instead of the one RunPod puts in \
                each pod; leave it unset unless that one stops working",
        made_by_viy: false,
        pem: false,
    },
    Spec {
        name: "VLLM_API_KEY",
        about: "the model server's key; viy makes it",
        made_by_viy: true,
        pem: false,
    },
    Spec {
        name: "SANDBOX_GIT_PASSWORD",
        about: "password of the model's encrypted git repositories; /git init makes it",
        made_by_viy: true,
        pem: false,
    },
];

/// The secret called `name`, `None` for a name viy does not read.
pub fn spec(name: &str) -> Option<&'static Spec> {
    SPECS.iter().find(|spec| spec.name == name)
}

/// Whether `name` is a secret viy reads.
pub fn is_secret(name: &str) -> bool {
    spec(name).is_some()
}

/// Where a secret's value came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Environment,
    Store,
    /// The global config file, in plain text.
    ConfigFile,
}

/// `name`'s value and where it came from, else `None`: the environment
/// (`env`), else the store, else the global config file. An empty value is
/// none.
pub fn find(
    paths: &Paths,
    name: &str,
    env: impl Fn(&str) -> Option<String>,
) -> io::Result<Option<(String, Source)>> {
    if let Some(value) = env(name).filter(|v| !v.trim().is_empty()) {
        return Ok(Some((value, Source::Environment)));
    }
    if let Some(value) = Store::new(paths).get(name)? {
        return Ok(Some((value, Source::Store)));
    }
    Ok(in_config_file(paths)?
        .remove(name)
        .map(|value| (value, Source::ConfigFile)))
}

/// `name`'s value as [`find`] finds it with this process's environment.
pub fn get(paths: &Paths, name: &str) -> io::Result<Option<String>> {
    Ok(find(paths, name, |key| std::env::var(key).ok())?.map(|(value, _)| value))
}

/// The secrets the global config file sets, not empty, in plain text.
pub fn in_config_file(paths: &Paths) -> io::Result<BTreeMap<String, String>> {
    Ok(parse_env_file(&paths.config_file())?
        .into_iter()
        .filter(|(name, value)| is_secret(name) && !value.is_empty())
        .collect())
}

/// The store's file: its format's version and the values by name.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored {
    version: u8,
    secrets: BTreeMap<String, String>,
}

/// viy's secret store: `secrets.json` in a folder, mode 0600. Writers take
/// an flock on `secrets.lock` beside it, so two viy processes never drop
/// each other's secret, and replace the file in one step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Store {
    dir: PathBuf,
}

impl Store {
    /// The store in viy's state folder.
    pub fn new(paths: &Paths) -> Self {
        Self::at(paths.state_dir())
    }

    /// The store in `dir`.
    pub fn at(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    /// The file the values are in.
    pub fn file(&self) -> PathBuf {
        self.dir.join(FILE)
    }

    /// Every value, by name; empty when there is no file yet.
    pub fn values(&self) -> io::Result<BTreeMap<String, String>> {
        Ok(self.read()?.secrets)
    }

    /// `name`'s value, `None` when the store has none.
    pub fn get(&self, name: &str) -> io::Result<Option<String>> {
        Ok(self.read()?.secrets.remove(name))
    }

    /// Keeps `value` as `name`, trimmed; an empty value is refused.
    pub fn set(&self, name: &str, value: &str) -> io::Result<()> {
        check_name(name)?;
        let value = value.trim();
        if value.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{name}: an empty value is not kept"),
            ));
        }
        let _lock = self.lock()?;
        let mut stored = self.read()?;
        stored.secrets.insert(name.to_string(), value.to_string());
        self.write(stored)
    }

    /// Forgets `name`; whether the store had it.
    pub fn remove(&self, name: &str) -> io::Result<bool> {
        let _lock = self.lock()?;
        let mut stored = self.read()?;
        if stored.secrets.remove(name).is_none() {
            return Ok(false);
        }
        self.write(stored)?;
        Ok(true)
    }

    /// `name`'s value, else the one `make` gives, kept first: two processes
    /// that both find none end up with the same value.
    pub fn get_or_make(
        &self,
        name: &str,
        make: impl FnOnce() -> io::Result<String>,
    ) -> io::Result<String> {
        check_name(name)?;
        let _lock = self.lock()?;
        let mut stored = self.read()?;
        if let Some(value) = stored.secrets.get(name) {
            return Ok(value.clone());
        }
        let value = make()?.trim().to_string();
        if value.is_empty() {
            return Err(io::Error::other(format!("{name}: made an empty value")));
        }
        stored.secrets.insert(name.to_string(), value.clone());
        self.write(stored)?;
        Ok(value)
    }

    fn read(&self) -> io::Result<Stored> {
        let file = self.file();
        let text = match std::fs::read_to_string(&file) {
            Ok(text) => text,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Stored::default()),
            Err(e) => return Err(io::Error::new(e.kind(), format!("{}: {e}", file.display()))),
        };
        let stored: Stored = serde_json::from_str(&text).map_err(|e| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{}: {e}", file.display()),
            )
        })?;
        if stored.version > VERSION {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "{}: version {} is newer than this viy reads ({VERSION})",
                    file.display(),
                    stored.version
                ),
            ));
        }
        Ok(stored)
    }

    fn write(&self, mut stored: Stored) -> io::Result<()> {
        stored.version = VERSION;
        let text = serde_json::to_string_pretty(&stored).map_err(io::Error::other)?;
        write_atomically(&self.file(), &format!("{text}\n"))
    }

    /// The store's lock, held until the file is dropped.
    fn lock(&self) -> io::Result<File> {
        private_dir(&self.dir)?;
        let path = self.dir.join(LOCK);
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(&path)
            .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", path.display())))?;
        file.lock()?;
        Ok(file)
    }
}

/// Creates `dir` mode 0700 when it is missing; one that exists is left as
/// it is.
fn private_dir(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    if dir.is_dir() {
        return Ok(());
    }
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", dir.display())))
}

/// A name is an environment variable's: A-Z, 0-9 and `_`, as Codex's
/// `SecretName`.
fn check_name(name: &str) -> io::Result<()> {
    let ok = !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_');
    if ok {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{name:?} is not a secret's name: A-Z, 0-9 and _ only"),
        ))
    }
}

#[cfg(test)]
#[path = "secrets_tests.rs"]
mod tests;
