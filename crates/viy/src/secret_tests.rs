//! `viy secret` (kb d215) over a scratch home: what each action keeps,
//! removes and says, and that no value is ever printed.

use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt as _;

use pretty_assertions::assert_eq;
use viy_testkit::scratch::ScratchDir;

use super::*;

/// What `set` is given: `typed` at a terminal, else `piped`.
#[derive(Default)]
struct Given {
    typed: Option<String>,
    piped: String,
    prompts: Vec<String>,
}

impl Input for Given {
    fn hidden(&mut self, prompt: &str) -> Option<std::io::Result<String>> {
        self.prompts.push(prompt.to_string());
        self.typed.clone().map(Ok)
    }

    fn piped(&mut self) -> std::io::Result<String> {
        Ok(self.piped.clone())
    }
}

struct Rig {
    _scratch: ScratchDir,
    paths: Paths,
    env: HashMap<String, String>,
}

fn rig() -> Rig {
    let scratch = ScratchDir::new("viy-secret").unwrap();
    let paths = Paths::under(scratch.path());
    Rig {
        _scratch: scratch,
        paths,
        env: HashMap::new(),
    }
}

impl Rig {
    fn act(&self, action: SecretAction, given: &mut Given) -> Result<String, String> {
        let mut out = Vec::new();
        let env = |name: &str| self.env.get(name).cloned();
        run(
            &SecretArgs {
                action: Some(action),
            },
            &self.paths,
            &env,
            given,
            &mut out,
        )
        .map_err(|f| f.message().unwrap_or_default().to_string())?;
        Ok(String::from_utf8(out).unwrap())
    }

    fn set(&self, name: &str, given: &mut Given) -> Result<String, String> {
        self.act(SecretAction::Set { name: name.into() }, given)
    }

    fn stored(&self, name: &str) -> Option<String> {
        Store::new(&self.paths).get(name).unwrap()
    }

    fn config(&self, text: &str) {
        std::fs::create_dir_all(self.paths.config_dir()).unwrap();
        std::fs::write(self.paths.config_file(), text).unwrap();
    }

    fn config_text(&self) -> String {
        std::fs::read_to_string(self.paths.config_file()).unwrap_or_default()
    }
}

fn typed(value: &str) -> Given {
    Given {
        typed: Some(value.into()),
        ..Given::default()
    }
}

fn piped(value: &str) -> Given {
    Given {
        piped: value.into(),
        ..Given::default()
    }
}

#[test]
fn set_keeps_a_typed_value_owner_only_and_says_nothing_of_it() {
    let rig = rig();
    let mut given = typed("rpa_typed0123\n");
    let said = rig.set("RUNPOD_API_KEY", &mut given).unwrap();
    assert_eq!(given.prompts, ["RUNPOD_API_KEY (not shown): "]);
    assert_eq!(said, "RUNPOD_API_KEY kept in viy's secrets\n");
    assert_eq!(
        rig.stored("RUNPOD_API_KEY").as_deref(),
        Some("rpa_typed0123")
    );
    let file = Store::new(&rig.paths).file();
    assert_eq!(
        std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    // Piped, as from a password manager.
    let said = rig
        .set("TAVILY_API_KEY", &mut piped("tvly-piped0123\n"))
        .unwrap();
    assert!(!said.contains("tvly-piped0123"), "{said}");
    assert_eq!(
        rig.stored("TAVILY_API_KEY").as_deref(),
        Some("tvly-piped0123")
    );
}

#[test]
fn set_refuses_nothing_or_a_value_with_spaces_and_keeps_the_old_one() {
    let rig = rig();
    rig.set("HF_TOKEN", &mut typed("hf_first")).unwrap();
    assert_eq!(
        rig.set("HF_TOKEN", &mut typed("  ")).unwrap_err(),
        "nothing was given: HF_TOKEN is unchanged"
    );
    assert_eq!(
        rig.set("HF_TOKEN", &mut piped("hf_a\nhf_b\n")).unwrap_err(),
        "that has spaces or line breaks in it, which a key has not: HF_TOKEN is unchanged"
    );
    assert_eq!(rig.stored("HF_TOKEN").as_deref(), Some("hf_first"));
}

/// A PEM has several lines: it is piped from its file, never typed (the
/// lines after the first would go to the shell).
#[test]
fn a_pem_is_piped_whole_and_checked() {
    let rig = rig();
    // Spelled in two pieces, so the repository's secret scan does not
    // take the test's PEM for a real one.
    let pem = format!(
        "{}\nMIIEvQ\nIBADAN\n{}\n",
        concat!("-----BEGIN ", "PRIVATE KEY-----"),
        concat!("-----END ", "PRIVATE KEY-----")
    );
    assert_eq!(
        rig.set("NEBIUS_SERVICE_KEY", &mut typed("-----BEGIN"))
            .unwrap_err(),
        "NEBIUS_SERVICE_KEY is a PEM file of several lines: viy secret set NEBIUS_SERVICE_KEY < \
         key.pem"
    );
    assert_eq!(
        rig.set("NEBIUS_SERVICE_KEY", &mut piped("not a key"))
            .unwrap_err(),
        "NEBIUS_SERVICE_KEY takes a private key in PEM form (-----BEGIN ... PRIVATE KEY-----): \
         nothing was kept"
    );
    rig.set("NEBIUS_SERVICE_KEY", &mut piped(&pem)).unwrap();
    assert_eq!(
        rig.stored("NEBIUS_SERVICE_KEY").as_deref(),
        Some(pem.trim())
    );
}

#[test]
fn set_drops_the_plain_text_line_and_says_when_the_environment_wins() {
    let mut rig = rig();
    rig.config("RUNPOD_API_KEY=rpa_plain\nBACKEND=runpod\n");
    rig.env.insert("RUNPOD_API_KEY".into(), "rpa_env".into());
    let said = rig.set("RUNPOD_API_KEY", &mut typed("rpa_new")).unwrap();
    assert_eq!(
        said,
        format!(
            "RUNPOD_API_KEY kept in viy's secrets\nremoved its plain-text line from {}\n\
             RUNPOD_API_KEY is also set in this environment, which viy takes while it is set\n",
            rig.paths.config_file().display()
        )
    );
    assert_eq!(rig.config_text(), "BACKEND=runpod\n");
}

#[test]
fn list_says_where_each_is_from_and_never_a_value() {
    let mut rig = rig();
    rig.config("HF_TOKEN=hf_plain0123\n");
    rig.set("RUNPOD_API_KEY", &mut typed("rpa_stored0123"))
        .unwrap();
    rig.env
        .insert("TAVILY_API_KEY".into(), "tvly-env0123".into());
    let said = rig.act(SecretAction::List, &mut Given::default()).unwrap();
    for value in ["hf_plain0123", "rpa_stored0123", "tvly-env0123"] {
        assert!(!said.contains(value), "{said}");
    }
    let place = |name: &str| {
        let line = said.lines().find(|l| l.starts_with(name)).unwrap();
        line[26..44].trim().to_string()
    };
    assert_eq!(place("RUNPOD_API_KEY"), "viy's secrets");
    assert_eq!(place("HF_TOKEN"), "config file");
    assert_eq!(place("TAVILY_API_KEY"), "environment");
    assert_eq!(place("ENDPOINT_API_KEY"), "not set");
    assert_eq!(place("VLLM_API_KEY"), "made when needed");
    assert!(
        said.ends_with(&format!(
            "{} holds some in plain text: viy secret import moves them\n",
            rig.paths.config_file().display()
        )),
        "{said}"
    );
    assert_eq!(said.lines().count(), secrets::SPECS.len() + 3);
}

#[test]
fn remove_forgets_it_in_both_places() {
    let rig = rig();
    rig.set("HF_TOKEN", &mut typed("hf_stored")).unwrap();
    rig.config("HF_TOKEN=hf_plain\nGPU_TYPE=x\n");
    let said = rig
        .act(
            SecretAction::Remove {
                name: "HF_TOKEN".into(),
            },
            &mut Given::default(),
        )
        .unwrap();
    assert_eq!(
        said,
        format!(
            "HF_TOKEN removed from viy's secrets and {}\n",
            rig.paths.config_file().display()
        )
    );
    assert_eq!(rig.stored("HF_TOKEN"), None);
    assert_eq!(rig.config_text(), "GPU_TYPE=x\n");
    let said = rig
        .act(
            SecretAction::Remove {
                name: "HF_TOKEN".into(),
            },
            &mut Given::default(),
        )
        .unwrap();
    assert_eq!(said, "HF_TOKEN: viy keeps none\n");
}

/// `import` moves each plain-text secret into the store and drops its
/// line; one the store holds another value for is left, and said.
#[test]
fn import_moves_the_config_files_secrets() {
    let rig = rig();
    assert_eq!(
        rig.act(SecretAction::Import, &mut Given::default())
            .unwrap(),
        format!(
            "{} holds no secret: nothing to import\n",
            rig.paths.config_file().display()
        )
    );
    rig.set("HF_TOKEN", &mut typed("hf_kept")).unwrap();
    rig.config("RUNPOD_API_KEY=rpa_plain\nHF_TOKEN=hf_other\nTAVILY_API_KEY=\nGPU_TYPE=x\n");
    let said = rig
        .act(SecretAction::Import, &mut Given::default())
        .unwrap();
    assert_eq!(
        said,
        "HF_TOKEN: viy's secrets hold another value, which viy takes; the config file's line is \
         left (viy secret set HF_TOKEN keeps the one you choose)\nRUNPOD_API_KEY moved into \
         viy's secrets\n"
    );
    assert_eq!(rig.stored("RUNPOD_API_KEY").as_deref(), Some("rpa_plain"));
    assert_eq!(rig.stored("HF_TOKEN").as_deref(), Some("hf_kept"));
    assert_eq!(
        rig.config_text(),
        "HF_TOKEN=hf_other\nTAVILY_API_KEY=\nGPU_TYPE=x\n"
    );
}

/// The parser takes only the names viy reads, and no value.
#[test]
fn the_parser_takes_a_known_name_and_no_value() {
    use clap::Parser as _;
    #[derive(clap::Parser)]
    struct P {
        #[command(subcommand)]
        action: SecretAction,
    }
    assert!(P::try_parse_from(["viy", "set", "RUNPOD_API_KEY"]).is_ok());
    assert!(P::try_parse_from(["viy", "set", "RUNPOD_KEY"]).is_err());
    assert!(P::try_parse_from(["viy", "set", "RUNPOD_API_KEY", "rpa_x"]).is_err());
}
