//! The Claude route against the installed Claude Code, offline (WP 9.71's
//! gate). Never run by `cargo test`: it starts Claude Code, so it runs by
//! hand inside `bwrap --unshare-net` with a fake Messages API on loopback
//! and a scratch profile home holding a fake claude.ai sign-in:
//!
//! - `CLAUDE_OFFLINE_BIN`: a wrapper that sets `ANTHROPIC_BASE_URL` to the
//!   fake API and runs Claude Code;
//! - `CLAUDE_OFFLINE_HOME`: the scratch profile home;
//! - `CLAUDE_OFFLINE_RUN`: a scratch run folder;
//! - `CLAUDE_OFFLINE_RELAY`: the `viy` binary, whose `relay` Claude Code
//!   starts.
//!
//! The fake API answers "RUN TOOL" with a call of `run_shell`, a tool
//! result with "SAW <result>", anything else with "ECHO <text>".

// cfg(test) so its helpers may unwrap, as test code (clippy.toml).
#[cfg(test)]
#[path = "offline/run.rs"]
mod run;
