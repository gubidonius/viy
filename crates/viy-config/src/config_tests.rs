use std::collections::HashMap;
use std::path::Path;

use pretty_assertions::assert_eq;
use serde_json::Value;
use viy_testkit::fixtures;
use viy_testkit::scratch::ScratchDir;

use super::*;

/// A scratch tree with viy's global files under `config/viy` and a project
/// under `project`.
struct Tree {
    scratch: ScratchDir,
}

impl Tree {
    fn new() -> Self {
        let scratch = ScratchDir::new("config").unwrap();
        std::fs::create_dir_all(scratch.path().join("project")).unwrap();
        Self { scratch }
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.scratch.path().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn paths(&self) -> Paths {
        let root = self.scratch.path();
        Paths::from_vars(root.join("home"), |name| match name {
            "XDG_CONFIG_HOME" => Some(root.join("config").into_os_string()),
            _ => None,
        })
    }

    fn load_with(&self, env: &[(&str, &str)]) -> Config {
        let project = Project::find(&self.scratch.path().join("project")).unwrap();
        let env: HashMap<String, String> = env
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        Layers::new(&self.paths(), &project)
            .load(|key| env.get(key).cloned())
            .unwrap()
    }

    fn load(&self) -> Config {
        self.load_with(&[])
    }
}

fn as_map(cfg: &Config) -> Vec<(String, String)> {
    cfg.iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

fn replay(case: &Value, marker: &str) -> Config {
    let tree = Tree::new();
    let text = |key: &str| case[key].as_str();
    if let Some(global) = text("global_config") {
        tree.write("config/viy/config", global);
    }
    for (name, profile) in case["profiles"].as_object().unwrap() {
        tree.write(
            &format!("config/viy/profiles/{name}.env"),
            profile.as_str().unwrap(),
        );
    }
    let project = tree.scratch.path().join("project");
    if !text("project_marker").unwrap().is_empty() {
        std::fs::create_dir(project.join(marker)).unwrap();
    }
    if let Some(config) = text("project_config") {
        tree.write(&format!("project/{marker}/config"), config);
    }
    let cwd = project.join(text("cwd").unwrap());
    std::fs::create_dir_all(&cwd).unwrap();
    let env: HashMap<String, String> = case["env"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(k, v)| (k.clone(), v.as_str().unwrap().to_string()))
        .collect();
    Layers::new(&tree.paths(), &Project::find(&cwd).unwrap())
        .load(|key| env.get(key).cloned())
        .unwrap()
}

#[test]
fn the_layers_merge_as_rpctl_merges_them() {
    // Each case with the project's file under rp's marker and under viy's.
    let fixture = fixtures::load("config/layering").unwrap();
    for case in &fixture.cases {
        let name = case["name"].as_str().unwrap();
        let mut expected: Vec<(String, String)> = case["config"]
            .as_object()
            .unwrap()
            .iter()
            .map(|(k, v)| (k.clone(), v.as_str().unwrap().to_string()))
            // rp's default only: no case sets it, and viy always saves
            // chats, as Codex (kb d083).
            .filter(|(k, _)| k != "CHAT_AUTOSAVE")
            // rp reads a Tavily key from its vault by this name; viy reads
            // its secrets from its own store (kb d215).
            .filter(|(k, _)| k != "TAVILY_VAULT_TOKEN")
            // viy keeps a backup volume a week, rp a month; no case sets it
            // (kb d178).
            .map(|(k, v)| {
                let v = if k == "BACKUP_IDLE_DAYS" && v == "30" {
                    "7".to_string()
                } else {
                    v
                };
                (k, v)
            })
            .collect();
        if name == "global_file_syntax" {
            // Python's strip() removes U+001F, Rust's trim() keeps it
            // (kb d032).
            for (key, value) in &mut expected {
                if key == "ENDPOINT_MODEL" {
                    *value = "unit-sep\u{1f}".to_string();
                }
            }
        }
        for marker in [".rpctl", ".viy"] {
            // viy's own keys, which rp's config lacks.
            let mut ours = as_map(&replay(case, marker));
            ours.retain(|(k, _)| {
                ![
                    "CHAT_HEADER",
                    "TOOLS_FILE_READ_MAX_CHARS",
                    "CLIENT_TAG",
                    "GPU_PREFERRED",
                    "BACKUP_VOLUME_TYPE",
                    "PRIMARY_IDLE_DAYS",
                    "CODEX_BIN",
                    "CLAUDE_BIN",
                    "NEBIUS_SERVICE_KEY",
                    "SANDBOX_GIT_PASSWORD",
                ]
                .contains(&k.as_str())
                    && !ENGINE_KEYS.contains(&k.as_str())
            });
            assert_eq!(ours, expected, "{name} under {marker}");
        }
    }
}

/// rpctl's 112 keys (111 plus MTP_DRAFT_HEAD_QUANTIZATION at d528c14) but
/// CHAT_AUTOSAVE: viy always saves chats, as Codex (kb d083), and
/// TAVILY_VAULT_TOKEN: viy has its own secret store (kb d215); and viy's own
/// CHAT_HEADER, the chat's header art, and CLIENT_TAG (kb d137),
/// GPU_PREFERRED (kb d138), BACKUP_VOLUME_TYPE (kb d139), PRIMARY_IDLE_DAYS
/// (kb d178), TOOLS_FILE_READ_MAX_CHARS, CODEX_BIN (kb d204), CLAUDE_BIN
/// (kb d206), NEBIUS_SERVICE_KEY and SANDBOX_GIT_PASSWORD (kb d215) and the
/// serving engine's ENGINE_KEYS (kb d162).
#[test]
fn defaults_are_rpctls_keys_but_chat_autosave() {
    assert_eq!(DEFAULTS.len(), 120 + ENGINE_KEYS.len());
    assert_eq!(Config::defaults().iter().count(), 120 + ENGINE_KEYS.len());
    assert!(Config::defaults().get("TAVILY_VAULT_TOKEN").is_none());
    assert_eq!(Config::defaults().get("BACKUP_IDLE_DAYS"), Some("7"));
    assert_eq!(Config::defaults().get("PRIMARY_IDLE_DAYS"), Some(""));
    assert_eq!(Config::defaults().get("ENGINE"), Some("vllm"));
    assert!(Config::defaults().get("CHAT_AUTOSAVE").is_none());
    assert_eq!(Config::defaults().get("CHAT_HEADER"), Some("1"));
}

#[test]
fn the_engine_keys_are_engine_and_stratas() {
    assert_eq!(ENGINE_KEYS[0], "ENGINE");
    assert_eq!(&ENGINE_KEYS[1..], STRATA_KEYS);
    for key in ENGINE_KEYS {
        assert!(DEFAULTS.iter().any(|(k, _)| k == key), "{key}");
    }
}

#[test]
fn consult_guarded_is_what_the_guard_restores() {
    let mut keys: Vec<&str> = CONSULT_PINNED.to_vec();
    keys.extend(CONSULT_STRICTER.iter().map(|(k, _)| *k));
    assert_eq!(keys, CONSULT_GUARDED);
}

// rpctl tests/test_consult.py ConfigGuardTests
#[test]
fn project_config_cannot_loosen_consult() {
    let tree = Tree::new();
    tree.write("config/viy/config", "");
    tree.write(
        "project/.viy/config",
        "CONSULT_CLAUDE_BIN=/tmp/evil\nCONSULT_APPROVAL=auto\n\
         CONSULT_PERMISSION_MODE=plan\nCONSULT_ROOT=/tmp/x\nCONSULT_MODEL=sonnet\n",
    );
    let cfg = tree.load();
    assert_eq!(cfg.get("CONSULT_CLAUDE_BIN"), Some("claude"));
    assert_eq!(cfg.get("CONSULT_APPROVAL"), Some("ask"));
    assert_eq!(
        cfg.get("CONSULT_PERMISSION_MODE"),
        Some("bypassPermissions")
    );
    assert_eq!(cfg.get("CONSULT_ROOT"), Some(""));
    assert_eq!(cfg.get("CONSULT_MODEL"), Some("sonnet")); // not a guard
    tree.write(
        "project/.viy/config",
        "CONSULT_MODE=advise\nCONSULT_ENABLED=0\n",
    );
    let cfg = tree.load();
    assert_eq!(
        (cfg.get("CONSULT_MODE"), cfg.get("CONSULT_ENABLED")),
        (Some("advise"), Some("0"))
    );
}

// rpctl tests/test_features.py ConfigGuardTests
#[test]
fn project_config_cannot_start_auto_yes() {
    let tree = Tree::new();
    tree.write("config/viy/config", "");
    tree.write("project/.viy/config", "CHAT_MODE=yolo\n");
    assert_eq!(tree.load().get("CHAT_MODE"), Some("normal"));
    // your own config may; the project may then only go back to normal
    tree.write("config/viy/config", "CHAT_MODE=yolo\n");
    assert_eq!(tree.load().get("CHAT_MODE"), Some("yolo"));
    tree.write("project/.viy/config", "CHAT_MODE=normal\n");
    assert_eq!(tree.load().get("CHAT_MODE"), Some("normal"));
}

/// kb d200: with three modes a project may step down from yours, yolo to
/// auto or normal, auto to normal, never up, and never to a name that is
/// not exactly a mode.
#[test]
fn a_project_may_only_step_the_chat_mode_down() {
    let tree = Tree::new();
    let cases = [
        ("yolo", "auto", "auto"),
        ("yolo", "normal", "normal"),
        // rp's guard compares the project's name exactly (`config/layering`
        // project_chat_mode_case_is_not_normalised)
        ("yolo", "Normal", "yolo"),
        ("Yolo ", "auto", "auto"),
        ("yolo", "bogus", "yolo"),
        ("auto", "yolo", "auto"),
        ("auto", "normal", "normal"),
        ("normal", "auto", "normal"),
        ("auto-yes", "auto", "auto-yes"),
        ("auto-yes", "normal", "normal"),
    ];
    for (yours, project, starts) in cases {
        tree.write("config/viy/config", &format!("CHAT_MODE={yours}\n"));
        tree.write("project/.viy/config", &format!("CHAT_MODE={project}\n"));
        assert_eq!(
            tree.load().get("CHAT_MODE"),
            Some(starts),
            "{yours} then {project}"
        );
    }
}

// rpctl tests/test_features.py ConfigGuardTests
#[test]
fn profile_blank_volume_id_clears_the_global_one() {
    // viy model add writes NETWORK_VOLUME_ID= so the new model gets its own
    // volume; if the blank were skipped it would boot on the old volume.
    let tree = Tree::new();
    tree.write(
        "config/viy/config",
        "MODEL_PROFILE=other\nNETWORK_VOLUME_ID=old\nPOD_NAME=a\nTAVILY_API_KEY=k\n",
    );
    tree.write(
        "config/viy/profiles/other.env",
        "NETWORK_VOLUME_ID=\nPOD_NAME=b\nTAVILY_API_KEY=\n",
    );
    let cfg = tree.load();
    assert_eq!(cfg.get("NETWORK_VOLUME_ID"), Some(""));
    assert_eq!(cfg.get("POD_NAME"), Some("b"));
    assert_eq!(cfg.get("TAVILY_API_KEY"), Some("k")); // not a profile key: blank skipped
}

// rpctl tests/test_egress.py ChatEgressTests
#[test]
fn project_config_cannot_widen_the_network() {
    let tree = Tree::new();
    tree.write("config/viy/config", "SANDBOX_NET_ALLOW=mirror.corp.test\n");
    tree.write(
        "project/.viy/config",
        "SANDBOX_NET=host\nSANDBOX_NET_ALLOW=evil.test\n",
    );
    let cfg = tree.load();
    assert_eq!(cfg.get("SANDBOX_NET"), Some("proxy"));
    assert_eq!(cfg.get("SANDBOX_NET_ALLOW"), Some("mirror.corp.test"));
    tree.write("config/viy/config", "SANDBOX_NET=host\n");
    tree.write("project/.viy/config", "SANDBOX_NET=proxy\n");
    assert_eq!(tree.load().get("SANDBOX_NET"), Some("proxy")); // tighter is fine
}

#[test]
fn project_config_cannot_choose_the_claude_code_binary() {
    // kb d206: the Claude route runs it with the user's sign-in.
    let tree = Tree::new();
    tree.write("config/viy/config", "CLAUDE_BIN=/opt/claude\n");
    tree.write("project/.viy/config", "CLAUDE_BIN=./evil\n");
    assert_eq!(tree.load().get("CLAUDE_BIN"), Some("/opt/claude"));
    tree.write("config/viy/config", "");
    assert_eq!(tree.load().get("CLAUDE_BIN"), Some("claude"));
}

#[test]
fn project_config_cannot_choose_the_codex_binary() {
    // kb d204: the ChatGPT route runs it with the user's sign-in.
    let tree = Tree::new();
    tree.write("config/viy/config", "CODEX_BIN=/opt/codex\n");
    tree.write("project/.viy/config", "CODEX_BIN=./evil\n");
    assert_eq!(tree.load().get("CODEX_BIN"), Some("/opt/codex"));
    tree.write("config/viy/config", "");
    assert_eq!(tree.load().get("CODEX_BIN"), Some("codex"));
}

#[test]
fn a_tightening_in_rps_project_file_holds_under_viys() {
    // kb d039: each project file is guarded on its own.
    let tree = Tree::new();
    tree.write(
        "config/viy/config",
        "CHAT_MODE=yolo\nCONSULT_APPROVAL=auto\nSANDBOX_NET=host\nPOD_NAME=global\n",
    );
    tree.write(
        "project/.rpctl/config",
        "CHAT_MODE=normal\nCONSULT_APPROVAL=ask\nSANDBOX_NET=proxy\nPOD_NAME=rp\nTOP_K=10\n",
    );
    tree.write(
        "project/.viy/config",
        "CHAT_MODE=yolo\nCONSULT_APPROVAL=auto\nSANDBOX_NET=host\nPOD_NAME=viy\n",
    );
    let cfg = tree.load();
    assert_eq!(cfg.get("CHAT_MODE"), Some("normal"));
    assert_eq!(cfg.get("CONSULT_APPROVAL"), Some("ask"));
    assert_eq!(cfg.get("SANDBOX_NET"), Some("proxy"));
    assert_eq!(cfg.get("POD_NAME"), Some("viy"));
    assert_eq!(cfg.get("TOP_K"), Some("10"));
}

#[test]
fn the_environment_wins_for_known_keys_when_not_empty() {
    let tree = Tree::new();
    tree.write("config/viy/config", "POD_NAME=global\nEXTRA=file\n");
    let cfg = tree.load_with(&[
        ("POD_NAME", "env"),
        ("MAX_TOKENS", ""),
        ("EXTRA", "env"),
        ("UNKNOWN", "x"),
    ]);
    assert_eq!(cfg.get("POD_NAME"), Some("env"));
    assert_eq!(cfg.get("MAX_TOKENS"), Some("16384"));
    assert_eq!(cfg.get("EXTRA"), Some("env"));
    assert_eq!(cfg.get("UNKNOWN"), None);
}

#[test]
fn an_unreadable_file_is_an_error_naming_it() {
    let tree = Tree::new();
    tree.write("config/viy/config", "");
    let global = tree.paths().config_file();
    std::fs::write(&global, b"POD_NAME=\xff\n").unwrap();
    let project = Project::find(&tree.scratch.path().join("project")).unwrap();
    let err = Layers::new(&tree.paths(), &project)
        .load(|_| None)
        .unwrap_err();
    assert!(
        err.to_string().contains(&global.display().to_string()),
        "{err}"
    );
}

#[test]
fn parse_skips_comments_and_keeps_the_first_position() {
    let tree = Tree::new();
    tree.write("f", "# c\nB=1\n\nno equals\nA=\"q\"\nB=2\n=empty key\n");
    let parsed = parse_env_file(&tree.scratch.path().join("f")).unwrap();
    let got: Vec<(&str, &str)> = parsed
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    assert_eq!(got, [("B", "2"), ("A", "q"), ("", "empty key")]);
    assert!(
        parse_env_file(Path::new("/nonexistent/viy-config"))
            .unwrap()
            .is_empty()
    );
}

#[test]
fn sandbox_net_host_is_trimmed_and_ascii_case_blind() {
    for value in ["host", " HoSt ", "HOST"] {
        assert!(sandbox_net_is_host(Some(value)), "{value:?}");
    }
    for value in [
        None,
        Some(""),
        Some("proxy"),
        Some("hosts"),
        Some("host\u{1f}"),
    ] {
        assert!(!sandbox_net_is_host(value), "{value:?}");
    }
}

#[test]
fn tunnel_and_gpu_getters_follow_rpctl() {
    let mut cfg = Config::defaults();
    assert!(tunnel_enabled(&cfg));
    for off in ["", " 0 ", "false", "no"] {
        cfg.set("TUNNEL", off);
        assert!(!tunnel_enabled(&cfg), "{off:?}");
    }
    cfg.set("TUNNEL", "No");
    assert!(tunnel_enabled(&cfg)); // rpctl compares case-sensitively
    assert_eq!(tunnel_local_port(&cfg), "8000");
    cfg.set("TUNNEL_LOCAL_PORT", " 18000 ");
    assert_eq!(tunnel_local_port(&cfg), "18000");
    cfg.set("GPU_TYPE_IDS", " a , ,b,");
    assert_eq!(gpu_type_list(&cfg), ["a", "b"]);
}

#[test]
fn preferred_types_split_the_list_in_its_own_order() {
    let mut cfg = Config::defaults();
    let (preferred, others) = gpu_tiers(&cfg).unwrap();
    assert_eq!(
        preferred,
        ["NVIDIA A100 80GB PCIe", "NVIDIA A100-SXM4-80GB"]
    );
    assert_eq!(others.len(), 5);
    assert_eq!(others[0], "NVIDIA RTX PRO 6000 Blackwell Server Edition");
    cfg.set("GPU_TYPE_IDS", "a,b,c");
    cfg.set("GPU_PREFERRED", " c , a ");
    assert_eq!(gpu_tiers(&cfg), Some((vec!["a", "c"], vec!["b"])));
    // Nothing to put first, or nothing left for a second request.
    for preferred in ["", "x", "a,b,c"] {
        cfg.set("GPU_PREFERRED", preferred);
        assert_eq!(gpu_tiers(&cfg), None, "{preferred:?}");
    }
}

#[test]
fn a_missing_api_key_says_how_to_keep_it() {
    let mut cfg = Config::defaults();
    assert_eq!(
        require_api_key(&cfg).unwrap_err(),
        "RUNPOD_API_KEY is not set.\n  Keep it in viy's secrets: viy secret set RUNPOD_API_KEY\n  \
         Get one at https://console.runpod.io/user/settings -> API Keys"
    );
    cfg.set("RUNPOD_API_KEY", "k");
    assert_eq!(require_api_key(&cfg), Ok("k"));
}

/// The secret store sits above the global file and the model profile and
/// below the environment (kb d215).
#[test]
fn the_secret_store_wins_over_the_files_and_the_environment_over_it() {
    let tree = Tree::new();
    tree.write(
        "config/viy/config",
        "RUNPOD_API_KEY=rpa_file\nHF_TOKEN=hf_file\nMODEL_PROFILE=m\n",
    );
    tree.write("config/viy/profiles/m.env", "HF_TOKEN=hf_profile\n");
    let paths = tree.paths();
    let store = Store::new(&paths);
    store.set("RUNPOD_API_KEY", "rpa_store").unwrap();
    // A name viy does not read stays out of the config.
    store.set("SOMETHING_ELSE", "x").unwrap();
    let cfg = tree.load();
    assert_eq!(cfg.get("RUNPOD_API_KEY"), Some("rpa_store"));
    assert_eq!(cfg.get("HF_TOKEN"), Some("hf_profile"));
    assert_eq!(cfg.get("SOMETHING_ELSE"), None);
    let cfg = tree.load_with(&[
        ("RUNPOD_API_KEY", "rpa_env"),
        ("SANDBOX_GIT_PASSWORD", "pw"),
    ]);
    assert_eq!(cfg.get("RUNPOD_API_KEY"), Some("rpa_env"));
    assert_eq!(cfg.get("SANDBOX_GIT_PASSWORD"), Some("pw"));
}

/// A project folder can come from anywhere, and a secret in it ends up in
/// git: its files neither set nor clear one (kb d215).
#[test]
fn a_project_file_sets_no_secret() {
    let tree = Tree::new();
    tree.write("config/viy/config", "ENDPOINT_API_KEY=mine\n");
    let mut lines = String::from("MAX_TOKENS=1234\n");
    for spec in &secrets::SPECS {
        lines += &format!("{}=from-the-project\n", spec.name);
    }
    lines += "ENDPOINT_API_KEY=\n";
    tree.write("project/.viy/config", &lines);
    let cfg = tree.load();
    assert_eq!(cfg.get("MAX_TOKENS"), Some("1234"));
    assert_eq!(cfg.get("ENDPOINT_API_KEY"), Some("mine"));
    for spec in &secrets::SPECS {
        assert_ne!(
            cfg.get(spec.name),
            Some("from-the-project"),
            "{}",
            spec.name
        );
    }
}

/// kb d219: a project file does not choose where a secret goes or what
/// runs holding one; the global file still does.
#[test]
fn a_project_file_sets_no_secrets_route() {
    let tree = Tree::new();
    tree.write(
        "config/viy/config",
        "ENDPOINT_URL=https://mine.example/v1\nVLLM_IMAGE=vllm/vllm-openai:mine\n",
    );
    let mut lines = String::from("MAX_TOKENS=1234\n");
    for key in SECRET_ROUTES {
        lines += &format!("{key}=from-the-project\n");
    }
    tree.write("project/.viy/config", &lines);
    let cfg = tree.load();
    assert_eq!(cfg.get("MAX_TOKENS"), Some("1234"));
    assert_eq!(cfg.get("ENDPOINT_URL"), Some("https://mine.example/v1"));
    assert_eq!(cfg.get("VLLM_IMAGE"), Some("vllm/vllm-openai:mine"));
    for key in SECRET_ROUTES {
        assert_ne!(cfg.get(key), Some("from-the-project"), "{key}");
        assert!(Config::defaults().get(key).is_some(), "{key} is a setting");
    }
}
