//! `viy login` and `viy logout` (kb d204): the ChatGPT sign-in the chat's
//! ChatGPT route uses, done by Codex itself (`codex login`, `codex
//! logout`) in viy's own Codex home, so the sign-in is the chat's: the
//! user's own Codex, its sign-in and its sessions are neither read nor
//! changed.

use std::io::Write;

use viy_codex::Home;
use viy_config::Config;
use viy_config::Paths;

use crate::Failure;
use crate::cli::LoginArgs;

pub fn cmd_login(
    args: &LoginArgs,
    paths: &Paths,
    cfg: &Config,
    out: &mut (dyn Write + Send),
) -> Result<(), Failure> {
    let home = Home::in_state(&paths.state_dir(), cfg.get("CODEX_BIN"));
    let mut codex = vec!["login".to_string()];
    if args.status {
        codex.push("status".into());
    } else if args.device_auth {
        codex.push("--device-auth".into());
    }
    run(&home, &codex)?;
    if !args.status {
        writeln!(
            out,
            "/backend chatgpt in a chat now sends its turns to ChatGPT (viy logout signs out)"
        )
        .map_err(|e| Failure::from(e.to_string()))?;
    }
    Ok(())
}

pub fn cmd_logout(
    paths: &Paths,
    cfg: &Config,
    out: &mut (dyn Write + Send),
) -> Result<(), Failure> {
    let home = Home::in_state(&paths.state_dir(), cfg.get("CODEX_BIN"));
    run(&home, &["logout".to_string()])?;
    // The model list was that account's.
    for file in [home.catalog_file(), home.models_cache()] {
        let _ = std::fs::remove_file(file);
    }
    writeln!(out, "the chat's ChatGPT route is signed out")
        .map_err(|e| Failure::from(e.to_string()))
}

/// Runs `codex <args>` in `home` at the terminal; Codex says how it went.
fn run(home: &Home, args: &[String]) -> Result<(), Failure> {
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

#[cfg(test)]
#[path = "login_tests.rs"]
mod tests;
