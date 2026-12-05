//! `viy login` and `viy logout` (kb d204, d205): the default ChatGPT
//! profile's sign-in, done by Codex itself (`codex login`, `codex logout`)
//! in that profile's own home, so the user's own Codex, its sign-in and
//! its sessions are neither read nor changed. `viy profile` manages every
//! profile; these two are its shortcuts for ChatGPT.

use std::io::Write;

use viy_config::Config;
use viy_config::Paths;

use crate::Failure;
use crate::cli::LoginArgs;
use crate::profile;

pub fn cmd_login(
    args: &LoginArgs,
    paths: &Paths,
    cfg: &Config,
    out: &mut (dyn Write + Send),
) -> Result<(), Failure> {
    profile::login_default(
        &paths.state_dir(),
        &profile::Installed::new(cfg),
        args.device_auth,
        args.status,
        out,
    )
}

pub fn cmd_logout(
    paths: &Paths,
    cfg: &Config,
    out: &mut (dyn Write + Send),
) -> Result<(), Failure> {
    profile::logout_default(&paths.state_dir(), &profile::Installed::new(cfg), out)
}
