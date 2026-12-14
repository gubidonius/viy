//! `viy secret` (kb d215): the API keys and passwords viy reads, kept in
//! viy's secret store ([`viy_config::secrets`]). `list` says which are set
//! and where from, never a value; `set` takes one typed hidden at the
//! terminal or piped on stdin, never in argv, where `ps` and the shell's
//! history would see it; `remove` forgets one; `import` moves those the
//! global config file holds in plain text into the store.

use std::io::IsTerminal as _;
use std::io::Read as _;
use std::io::Write;

use clap::Args;
use clap::Subcommand;
use viy_config::Paths;
use viy_config::profiles;
use viy_config::secrets;
use viy_config::secrets::Source;
use viy_config::secrets::Spec;
use viy_config::secrets::Store;

use crate::Failure;

/// `viy secret`.
#[derive(Debug, Args)]
pub struct SecretArgs {
    #[command(subcommand)]
    pub action: Option<SecretAction>,
}

#[derive(Debug, Subcommand)]
pub enum SecretAction {
    /// Each secret viy reads: whether it is set and where from (never its value).
    List,
    /// Keep a secret: typed hidden at the terminal, or piped on stdin
    /// (`viy secret set NEBIUS_SERVICE_KEY < key.pem`).
    Set {
        #[arg(value_parser = names())]
        name: String,
    },
    /// Forget a secret, from viy's secrets and the config file.
    Remove {
        #[arg(value_parser = names())]
        name: String,
    },
    /// Move the secrets the config file holds in plain text into viy's secrets.
    Import,
}

fn names() -> clap::builder::PossibleValuesParser {
    clap::builder::PossibleValuesParser::new(secrets::SPECS.iter().map(|spec| spec.name))
}

/// Where `set` reads the value from: the terminal, hidden, or stdin.
pub(crate) trait Input {
    /// A line typed at the terminal with echo off; `None` when stdin is
    /// not a terminal.
    fn hidden(&mut self, prompt: &str) -> Option<std::io::Result<String>>;
    /// Everything piped on stdin.
    fn piped(&mut self) -> std::io::Result<String>;
}

/// The process's terminal and stdin.
struct Terminal;

impl Input for Terminal {
    fn hidden(&mut self, prompt: &str) -> Option<std::io::Result<String>> {
        std::io::stdin()
            .is_terminal()
            .then(|| crate::profile::read_hidden(prompt))
    }

    fn piped(&mut self) -> std::io::Result<String> {
        let mut text = String::new();
        std::io::stdin().read_to_string(&mut text)?;
        Ok(text)
    }
}

pub fn cmd_secret(
    args: &SecretArgs,
    paths: &Paths,
    out: &mut (dyn Write + Send),
) -> Result<(), Failure> {
    run(
        args,
        paths,
        &|name| std::env::var(name).ok(),
        &mut Terminal,
        out,
    )
}

macro_rules! say {
    ($out:expr, $($arg:tt)*) => {
        writeln!($out, $($arg)*).map_err(|e| Failure::from(e.to_string()))?
    };
}

fn io(e: std::io::Error) -> Failure {
    Failure::from(e.to_string())
}

pub(crate) fn run(
    args: &SecretArgs,
    paths: &Paths,
    env: &dyn Fn(&str) -> Option<String>,
    input: &mut dyn Input,
    out: &mut (dyn Write + Send),
) -> Result<(), Failure> {
    let store = Store::new(paths);
    match &args.action {
        None | Some(SecretAction::List) => list(paths, &store, env, out),
        Some(SecretAction::Set { name }) => set(paths, &store, spec(name)?, env, input, out),
        Some(SecretAction::Remove { name }) => remove(paths, &store, spec(name)?, env, out),
        Some(SecretAction::Import) => import(paths, &store, out),
    }
}

fn spec(name: &str) -> Result<&'static Spec, Failure> {
    secrets::spec(name).ok_or_else(|| Failure::from(format!("viy reads no secret {name}")))
}

fn list(
    paths: &Paths,
    store: &Store,
    env: &dyn Fn(&str) -> Option<String>,
    out: &mut (dyn Write + Send),
) -> Result<(), Failure> {
    let mut plain = false;
    for spec in &secrets::SPECS {
        let found = secrets::find(paths, spec.name, env).map_err(io)?;
        let place = match found.map(|(_, source)| source) {
            Some(Source::Environment) => "environment",
            Some(Source::Store) => "viy's secrets",
            Some(Source::ConfigFile) => {
                plain = true;
                "config file"
            }
            None if spec.made_by_viy => "made when needed",
            None => "not set",
        };
        say!(out, "{:<24}  {place:<16}  {}", spec.name, spec.about);
    }
    say!(
        out,
        "\nviy's secrets: {}, which only you can read",
        store.file().display()
    );
    if plain {
        say!(
            out,
            "{} holds some in plain text: viy secret import moves them",
            paths.config_file().display()
        );
    }
    Ok(())
}

/// What `set` was given: one line typed hidden, else all of stdin.
fn read_value(spec: &Spec, input: &mut dyn Input) -> Result<String, Failure> {
    let typed = input.hidden(&format!("{} (not shown): ", spec.name));
    let value = match typed {
        Some(_) if spec.pem => {
            return Err(format!(
                "{0} is a PEM file of several lines: viy secret set {0} < key.pem",
                spec.name
            )
            .into());
        }
        Some(line) => line.map_err(|e| Failure::from(format!("the terminal: {e}")))?,
        None => input
            .piped()
            .map_err(|e| Failure::from(format!("stdin: {e}")))?,
    };
    let value = value.trim().to_string();
    if value.is_empty() {
        return Err(format!("nothing was given: {} is unchanged", spec.name).into());
    }
    if spec.pem && !(value.starts_with("-----BEGIN ") && value.contains("PRIVATE KEY-----")) {
        return Err(format!(
            "{} takes a private key in PEM form (-----BEGIN ... PRIVATE KEY-----): nothing \
             was kept",
            spec.name
        )
        .into());
    }
    if !spec.pem && value.contains(char::is_whitespace) {
        return Err(format!(
            "that has spaces or line breaks in it, which a key has not: {} is unchanged",
            spec.name
        )
        .into());
    }
    Ok(value)
}

fn set(
    paths: &Paths,
    store: &Store,
    spec: &Spec,
    env: &dyn Fn(&str) -> Option<String>,
    input: &mut dyn Input,
    out: &mut (dyn Write + Send),
) -> Result<(), Failure> {
    let value = read_value(spec, input)?;
    store.set(spec.name, &value).map_err(io)?;
    say!(out, "{} kept in viy's secrets", spec.name);
    drop_plain_text(paths, spec, out)?;
    overridden(spec, env, out)
}

/// Removes the plain-text line the config file has for `spec`, now that
/// the store has it.
fn drop_plain_text(
    paths: &Paths,
    spec: &Spec,
    out: &mut (dyn Write + Send),
) -> Result<(), Failure> {
    if profiles::remove_key(paths, spec.name).map_err(io)? {
        say!(
            out,
            "removed its plain-text line from {}",
            paths.config_file().display()
        );
    }
    Ok(())
}

/// Says when the environment sets `spec`, which wins over the store.
fn overridden(
    spec: &Spec,
    env: &dyn Fn(&str) -> Option<String>,
    out: &mut (dyn Write + Send),
) -> Result<(), Failure> {
    if env(spec.name).is_some_and(|v| !v.trim().is_empty()) {
        say!(
            out,
            "{} is also set in this environment, which viy takes while it is set",
            spec.name
        );
    }
    Ok(())
}

fn remove(
    paths: &Paths,
    store: &Store,
    spec: &Spec,
    env: &dyn Fn(&str) -> Option<String>,
    out: &mut (dyn Write + Send),
) -> Result<(), Failure> {
    let had = store.remove(spec.name).map_err(io)?;
    let plain = profiles::remove_key(paths, spec.name).map_err(io)?;
    match (had, plain) {
        (false, false) => say!(out, "{}: viy keeps none", spec.name),
        (true, false) => say!(out, "{} removed from viy's secrets", spec.name),
        (had, true) => say!(
            out,
            "{} removed from {}{}",
            spec.name,
            if had { "viy's secrets and " } else { "" },
            paths.config_file().display()
        ),
    }
    overridden(spec, env, out)
}

fn import(paths: &Paths, store: &Store, out: &mut (dyn Write + Send)) -> Result<(), Failure> {
    let plain = secrets::in_config_file(paths).map_err(io)?;
    if plain.is_empty() {
        say!(
            out,
            "{} holds no secret: nothing to import",
            paths.config_file().display()
        );
        return Ok(());
    }
    let stored = store.values().map_err(io)?;
    for (name, value) in &plain {
        if stored.get(name).is_some_and(|kept| kept != value) {
            say!(
                out,
                "{name}: viy's secrets hold another value, which viy takes; the config file's \
                 line is left (viy secret set {name} keeps the one you choose)"
            );
            continue;
        }
        store.set(name, value).map_err(io)?;
        profiles::remove_key(paths, name).map_err(io)?;
        say!(out, "{name} moved into viy's secrets");
    }
    Ok(())
}

#[cfg(test)]
#[path = "secret_tests.rs"]
mod tests;
