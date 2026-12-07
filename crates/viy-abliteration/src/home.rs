//! A profile's home (`accounts/abliteration/<email>/`): `key.json` names
//! the tok entry that holds the API key (the name only, never the key),
//! and `models.json` is the model list as last fetched.

use std::io;
use std::path::PathBuf;

use serde_json::Value;
use serde_json::json;
use viy_config::atomic::write_atomically;
use viy_config::vault::Tok;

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

    /// The tok entry that holds the key; `None` when none is noted.
    pub fn vault(&self) -> io::Result<Option<String>> {
        let file = self.key_file();
        match std::fs::read_to_string(&file) {
            Ok(text) => {
                let noted: Value = serde_json::from_str(&text).map_err(|e| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("{}: {e}", file.display()),
                    )
                })?;
                Ok(noted["vault"]
                    .as_str()
                    .map(str::trim)
                    .filter(|name| !name.is_empty())
                    .map(str::to_string))
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Notes that the tok entry `name` holds the key.
    pub fn set_vault(&self, name: &str) -> io::Result<()> {
        write_atomically(&self.key_file(), &format!("{}\n", json!({"vault": name})))
    }

    /// Forgets which entry holds the key; the entry stays in the vault.
    pub fn forget_key(&self) -> io::Result<()> {
        match std::fs::remove_file(self.key_file()) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }

    /// The key, from the open tok entry the home names.
    pub fn key(&self, tok: &Tok) -> Result<String, String> {
        let name = self
            .vault()
            .map_err(|e| e.to_string())?
            .ok_or("no API key is noted for this profile")?;
        tok.open_token(&name)
    }
}

/// The tok entry viy keeps a profile's key in: `abliteration-<email>`.
pub fn vault_name(email: &str) -> String {
    format!("abliteration-{}", email.trim().to_lowercase())
}

#[cfg(test)]
#[path = "home_tests.rs"]
mod tests;
