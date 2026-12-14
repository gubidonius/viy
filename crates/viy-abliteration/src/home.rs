//! A profile's home (`accounts/abliteration/<email>/`): `key.json` holds
//! the API key, mode 0600 in a home only the user can enter, as Codex's
//! `auth.json` holds an API key (kb d213, d215); `models.json` is the model
//! list as last fetched.

use std::io;
use std::path::PathBuf;

use serde_json::Value;
use serde_json::json;
use viy_config::atomic::write_atomically;

/// `key.json`'s field for the key.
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

    /// Whether the home has a key.
    pub fn has_key(&self) -> io::Result<bool> {
        Ok(self
            .noted()?
            .is_some_and(|noted| given(&noted, KEY).is_some()))
    }

    /// Keeps the key; the file is written mode 0600.
    pub fn set_key(&self, key: &str) -> io::Result<()> {
        write_atomically(&self.key_file(), &format!("{}\n", json!({KEY: key})))
    }

    /// Forgets the key.
    pub fn forget_key(&self) -> io::Result<()> {
        match std::fs::remove_file(self.key_file()) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }

    /// The key the home holds.
    pub fn key(&self) -> Result<String, String> {
        let noted = self.noted().map_err(|e| e.to_string())?;
        noted
            .as_ref()
            .and_then(|noted| given(noted, KEY))
            .map(str::to_string)
            .ok_or_else(|| "none is kept in the profile's folder".to_string())
    }
}

/// `noted[field]` when it is a string with more than blanks in it.
fn given<'a>(noted: &'a Value, field: &str) -> Option<&'a str> {
    noted[field]
        .as_str()
        .map(str::trim)
        .filter(|v| !v.is_empty())
}

#[cfg(test)]
#[path = "home_tests.rs"]
mod tests;
