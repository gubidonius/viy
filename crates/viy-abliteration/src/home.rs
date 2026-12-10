//! A profile's home (`accounts/abliteration/<email>/`): `key.json` names
//! the open tok entry that holds the API key, or, where tok is not
//! installed, holds the key itself, mode 0600 in a home only the user can
//! enter, as Codex's `auth.json` holds an API key (kb d213); `models.json`
//! is the model list as last fetched.

use std::io;
use std::path::PathBuf;

use serde_json::Value;
use serde_json::json;
use viy_config::atomic::write_atomically;
use viy_config::vault::Tok;

/// `key.json`'s field for the tok entry.
const VAULT: &str = "vault";
/// `key.json`'s field for the key itself.
const KEY: &str = "key";

#[derive(Debug, Clone)]
pub struct Home {
    pub dir: PathBuf,
}

impl Home {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    pub fn key_file(&self) -> PathBuf {
        self.dir.join("key.json")
    }

    /// `GET /v1/models` as last fetched.
    pub fn catalog_file(&self) -> PathBuf {
        self.dir.join("models.json")
    }

    /// What `key.json` holds; `None` when there is none.
    fn noted(&self) -> io::Result<Option<Value>> {
        let file = self.key_file();
        match std::fs::read_to_string(&file) {
            Ok(text) => serde_json::from_str(&text).map(Some).map_err(|e| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("{}: {e}", file.display()),
                )
            }),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// The tok entry that holds the key; `None` when none is noted.
    pub fn vault(&self) -> io::Result<Option<String>> {
        Ok(self
            .noted()?
            .as_ref()
            .and_then(|noted| given(noted, VAULT))
            .map(str::to_string))
    }

    /// Whether the home has a key: the key itself, or an entry named.
    pub fn has_key(&self) -> io::Result<bool> {
        Ok(self
            .noted()?
            .is_some_and(|noted| given(&noted, KEY).or(given(&noted, VAULT)).is_some()))
    }

    /// Notes that the tok entry `name` holds the key.
    pub fn set_vault(&self, name: &str) -> io::Result<()> {
        write_atomically(&self.key_file(), &format!("{}\n", json!({VAULT: name})))
    }

    /// Keeps the key itself, where there is no tok to keep it in; the file
    /// is written mode 0600.
    pub fn set_key(&self, key: &str) -> io::Result<()> {
        write_atomically(&self.key_file(), &format!("{}\n", json!({KEY: key})))
    }

    /// Forgets the key, or which entry holds it; an entry stays in the
    /// vault.
    pub fn forget_key(&self) -> io::Result<()> {
        match std::fs::remove_file(self.key_file()) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }

    /// The key: the one the home holds, else the open tok entry's it names.
    pub fn key(&self, tok: &Tok) -> Result<String, String> {
        let noted = self.noted().map_err(|e| e.to_string())?;
        let noted = noted.as_ref();
        if let Some(key) = noted.and_then(|noted| given(noted, KEY)) {
            return Ok(key.to_string());
        }
        let name = noted
            .and_then(|noted| given(noted, VAULT))
            .ok_or("no API key is noted for this profile")?;
        tok.open_token(name)
    }
}

/// `noted[field]` when it is a string with more than blanks in it.
fn given<'a>(noted: &'a Value, field: &str) -> Option<&'a str> {
    noted[field]
        .as_str()
        .map(str::trim)
        .filter(|v| !v.is_empty())
}

/// The tok entry viy keeps a profile's key in: `abliteration-<email>`.
pub fn vault_name(email: &str) -> String {
    format!("abliteration-{}", email.trim().to_lowercase())
}

#[cfg(test)]
#[path = "home_tests.rs"]
mod tests;
