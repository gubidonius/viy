//! Model profiles and writing config keys back (rpctl's `config.py` from
//! `_write_kv` to `persist`, and `ensure_vllm_api_key`). A profile bundles the model and serving keys
//! for one model at `~/.config/viy/profiles/<name>.env`; MODEL_PROFILE in
//! the environment or else the global file selects it, and
//! [`crate::Layers`] layers it between the global and the project files.
//!
//! Every write replaces the file atomically, through a symlink to its
//! target, as Codex's `write_atomically` does, and leaves it readable by its
//! owner only (kb d040).

use std::fs;
use std::io;
use std::path::Path;
use std::path::PathBuf;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use indexmap::IndexMap;
use rand::TryRngCore;
use rand::rngs::OsRng;

use crate::Config;
use crate::Paths;
use crate::atomic::write_atomically;
use crate::config::assignment;
use crate::config::parse_env_file;
use crate::secrets::Store;

/// `profiles/<name>.env`.
pub fn profile_path(paths: &Paths, name: &str) -> PathBuf {
    paths.profiles_dir().join(format!("{name}.env"))
}

/// The profile MODEL_PROFILE names in `cfg`, trimmed, if any.
pub fn active_profile(cfg: &Config) -> Option<&str> {
    cfg.get("MODEL_PROFILE")
        .map(str::trim)
        .filter(|name| !name.is_empty())
}

/// The names of the `*.env` files in the profiles directory, sorted.
pub fn list_profiles(paths: &Paths) -> io::Result<Vec<String>> {
    let entries = match fs::read_dir(paths.profiles_dir()) {
        Ok(entries) => entries,
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) =>
        {
            return Ok(Vec::new());
        }
        Err(e) => return Err(e),
    };
    let mut names = Vec::new();
    for entry in entries {
        let path = entry?.path();
        if path.extension().is_some_and(|ext| ext == "env")
            && let Some(name) = path.file_stem().and_then(|stem| stem.to_str())
        {
            names.push(name.to_string());
        }
    }
    names.sort();
    Ok(names)
}

/// A profile's keys in file order; empty when it has no file.
pub fn read_profile(paths: &Paths, name: &str) -> io::Result<IndexMap<String, String>> {
    parse_env_file(&profile_path(paths, name))
}

/// Writes profile `name` from `mapping`, one `KEY=value` line each, over any
/// file already there. Returns its path.
pub fn write_profile<'a>(
    paths: &Paths,
    name: &str,
    mapping: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> io::Result<PathBuf> {
    let path = profile_path(paths, name);
    let text: String = mapping
        .into_iter()
        .map(|(key, value)| format!("{key}={value}\n"))
        .collect();
    write_atomically(&path, &text)?;
    Ok(path)
}

/// Sets `key` in the global config file.
pub fn set_key(paths: &Paths, key: &str, value: &str) -> io::Result<()> {
    write_kv(&paths.config_file(), key, value)
}

/// Remembers a value found at run time, such as NETWORK_VOLUME_ID: in the
/// active profile when there is one, so models don't overwrite each other's
/// settings, else in the global file. Sets it in `cfg` as well.
pub fn persist(cfg: &mut Config, paths: &Paths, key: &str, value: &str) -> io::Result<()> {
    let path = match active_profile(cfg) {
        Some(name) => profile_path(paths, name),
        None => paths.config_file(),
    };
    write_kv(&path, key, value)?;
    cfg.set(key, value);
    Ok(())
}

/// Removes every line of the global config file that sets `key`; whether
/// there was one. Comments and the other lines stay.
pub fn remove_key(paths: &Paths, key: &str) -> io::Result<bool> {
    let path = paths.config_file();
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(io::Error::new(e.kind(), format!("{}: {e}", path.display()))),
    };
    let kept: Vec<&str> = text
        .lines()
        .filter(|raw| !assignment(raw).is_some_and(|(k, _)| k == key))
        .collect();
    if kept.len() == text.lines().count() {
        return Ok(false);
    }
    let mut out = kept.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    write_atomically(&path, &out)?;
    Ok(true)
}

/// The endpoint's bearer token, VLLM_API_KEY: viy's own, never rp's (kb
/// d048), made once and kept in viy's secret store (kb d215). `sk-` and 32
/// random bytes in unpadded URL-safe base64, the shape of rpctl's
/// `secrets.token_urlsafe(32)`, from the system's random source as Codex
/// mints its secrets.
pub fn ensure_vllm_api_key(cfg: &mut Config, paths: &Paths) -> io::Result<String> {
    if let Some(key) = cfg.get("VLLM_API_KEY").filter(|k| !k.is_empty()) {
        return Ok(key.to_string());
    }
    let key = Store::new(paths).get_or_make("VLLM_API_KEY", || {
        let mut bytes = [0_u8; 32];
        OsRng.try_fill_bytes(&mut bytes).map_err(io::Error::other)?;
        Ok(format!("sk-{}", URL_SAFE_NO_PAD.encode(bytes)))
    })?;
    cfg.set("VLLM_API_KEY", &key);
    Ok(key)
}

/// Sets `key=value` in a `KEY=value` file, keeping its comments and order.
/// The first line that sets the key, as [`parse_env_file`] reads it,
/// becomes `KEY=value` and later ones go, since the last would win on load;
/// with none, the first `#KEY=` line is uncommented, else the line goes last.
fn write_kv(path: &Path, key: &str, value: &str) -> io::Result<()> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(io::Error::new(e.kind(), format!("{}: {e}", path.display()))),
    };
    let commented = format!("#{key}=");
    let sets = |raw: &str| assignment(raw).is_some_and(|(k, _)| k == key);
    let lines: Vec<&str> = text.lines().collect();
    let target = lines.iter().position(|raw| sets(raw)).or_else(|| {
        lines
            .iter()
            .position(|raw| raw.trim().starts_with(&commented))
    });
    let line = format!("{key}={value}");
    let mut out = String::new();
    for (i, raw) in lines.iter().enumerate() {
        if Some(i) == target {
            out.push_str(&line);
        } else if sets(raw) {
            continue;
        } else {
            out.push_str(raw);
        }
        out.push('\n');
    }
    if target.is_none() {
        out.push_str(&line);
        out.push('\n');
    }
    write_atomically(path, &out)
}

#[cfg(test)]
#[path = "profiles_tests.rs"]
mod tests;
