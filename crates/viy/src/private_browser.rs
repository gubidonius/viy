//! The user's default browser in a private window, for a sign-in that
//! must not take the account the browser is already signed in to (kb
//! d207): claude.ai signs in as the browser's account without asking.
//!
//! A browser's desktop entry says how it opens a private window, as its
//! `new-private-window` action (Firefox's `--private-window`, Chrome's
//! `--incognito`, Edge's `--inprivate`); the default browser is the one
//! `xdg-settings` names. [`PrivateBrowser::opener`] writes a program that
//! runs that action on the page it is given, for a program that opens
//! pages with `$BROWSER` (Claude Code 2.1.337, kb f220).

use std::io;
use std::os::unix::process::CommandExt as _;
use std::path::Path;
use std::path::PathBuf;

/// The default browser's private-window command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PrivateBrowser {
    /// What the browser calls itself (`Firefox Web Browser`).
    pub name: String,
    /// The action's command, its field codes (`%u`) left in.
    exec: Vec<String>,
}

impl PrivateBrowser {
    /// The user's default browser, when its entry has a private window and
    /// there is a display to open it on.
    pub fn default_browser() -> Option<Self> {
        if std::env::var_os("DISPLAY").is_none() && std::env::var_os("WAYLAND_DISPLAY").is_none() {
            return None;
        }
        let id = default_browser_id()?;
        Self::find(&id, &application_dirs())
    }

    /// The entry `id` in the first of `dirs` that has it.
    fn find(id: &str, dirs: &[PathBuf]) -> Option<Self> {
        let text = dirs
            .iter()
            .find_map(|d| std::fs::read_to_string(d.join(id)).ok())?;
        Self::from_entry(&text)
    }

    /// From a desktop entry's text: its name and its `new-private-window`
    /// action.
    pub(crate) fn from_entry(text: &str) -> Option<Self> {
        let mut section = "";
        let mut name = None;
        let mut exec = None;
        for line in text.lines().map(str::trim) {
            if let Some(header) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
                section = header;
            } else if let Some(value) = line.strip_prefix("Name=")
                && section == "Desktop Entry"
            {
                name.get_or_insert_with(|| value.to_string());
            } else if let Some(value) = line.strip_prefix("Exec=")
                && section == "Desktop Action new-private-window"
            {
                exec.get_or_insert_with(|| split_exec(value));
            }
        }
        let exec = exec.filter(|e| !e.is_empty())?;
        Some(Self {
            name: name.unwrap_or_else(|| exec[0].clone()),
            exec,
        })
    }

    /// The command that opens `page` in a private window: the action's,
    /// its field codes filled in.
    pub(crate) fn command(&self, page: &str) -> Vec<String> {
        let mut words = Vec::new();
        let mut placed = false;
        for word in &self.exec {
            match word.as_str() {
                "%u" | "%U" | "%f" | "%F" => {
                    words.push(page.to_string());
                    placed = true;
                }
                w if w.len() == 2 && w.starts_with('%') => {}
                w => words.push(w.replace("%%", "%")),
            }
        }
        if !placed {
            words.push(page.to_string());
        }
        words
    }

    /// Opens `page` in a private window, not waiting for the browser.
    pub fn open(&self, page: &str) -> io::Result<()> {
        let words = self.command(page);
        let (program, args) = words
            .split_first()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no command"))?;
        std::process::Command::new(program)
            .args(args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .process_group(0)
            .spawn()
            .map(drop)
    }

    /// Writes into `dir` a program that opens the page it is given in a
    /// private window of this browser, and returns its path.
    pub fn opener(&self, dir: &Path) -> io::Result<PathBuf> {
        use std::os::unix::fs::OpenOptionsExt as _;
        use std::os::unix::fs::PermissionsExt as _;
        let mut words = Vec::new();
        let mut page = false;
        for word in &self.exec {
            match word.as_str() {
                "%u" | "%U" | "%f" | "%F" => {
                    words.push("\"$@\"".to_string());
                    page = true;
                }
                // The other field codes are the entry's own: nothing.
                w if w.len() == 2 && w.starts_with('%') => {}
                w => words.push(quote(&w.replace("%%", "%"))),
            }
        }
        if !page {
            words.push("\"$@\"".into());
        }
        let path = dir.join("open-private");
        let _ = std::fs::remove_file(&path);
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o700)
            .open(&path)?;
        io::Write::write_all(
            &mut file,
            format!("#!/bin/sh\nexec {}\n", words.join(" ")).as_bytes(),
        )?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700))?;
        Ok(path)
    }
}

/// The default browser's desktop entry id (`firefox_firefox.desktop`).
fn default_browser_id() -> Option<String> {
    let asked = |program: &str, args: &[&str]| {
        let out = std::process::Command::new(program)
            .args(args)
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output()
            .ok()?;
        let id = String::from_utf8(out.stdout).ok()?.trim().to_string();
        (out.status.success() && id.ends_with(".desktop") && !id.contains('/')).then_some(id)
    };
    asked("xdg-settings", &["get", "default-web-browser"])
        .or_else(|| asked("xdg-mime", &["query", "default", "x-scheme-handler/https"]))
}

/// Where desktop entries are: `applications` in the XDG data folders.
fn application_dirs() -> Vec<PathBuf> {
    let home = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|d| d.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")));
    let rest = std::env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|d| !d.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    home.into_iter()
        .chain(rest.split(':').map(PathBuf::from))
        .filter(|d| d.is_absolute())
        .map(|d| d.join("applications"))
        .collect()
}

/// An `Exec` value's words: split on spaces, a double-quoted word taken
/// whole with its `\` escapes undone.
fn split_exec(value: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut quoted = false;
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => quoted = !quoted,
            '\\' if quoted => word.extend(chars.next()),
            c if c.is_whitespace() && !quoted => {
                if !word.is_empty() {
                    words.push(std::mem::take(&mut word));
                }
            }
            c => word.push(c),
        }
    }
    if !word.is_empty() {
        words.push(word);
    }
    words
}

/// `word` as one shell word.
fn quote(word: &str) -> String {
    format!("'{}'", word.replace('\'', r"'\''"))
}

#[cfg(test)]
#[path = "private_browser_tests.rs"]
mod tests;
