use std::os::unix::fs::PermissionsExt as _;

use pretty_assertions::assert_eq;

use super::*;

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("viy-codex-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

#[test]
fn prepare_makes_a_private_home_with_the_config() {
    let dir = scratch("prepare");
    let home = Home::new(dir.join("codex"), "codex");
    home.prepare().unwrap();
    assert_eq!(std::fs::read_to_string(home.config_file()).unwrap(), CONFIG);
    let mode = std::fs::metadata(&home.dir).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o700);
    assert!(home.work_dir().is_dir());
    // An edited config is put back.
    std::fs::write(home.config_file(), "shell_tool = true").unwrap();
    home.prepare().unwrap();
    assert_eq!(std::fs::read_to_string(home.config_file()).unwrap(), CONFIG);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn the_config_turns_codexs_own_tools_off() {
    for line in [
        "shell_tool = false",
        "unified_exec = false",
        "apps = false",
        "plugins = false",
        "web_search = \"disabled\"",
        "project_doc_max_bytes = 0",
        "approval_policy = \"never\"",
        "sandbox_mode = \"read-only\"",
        "forced_login_method = \"chatgpt\"",
        "persistence = \"none\"",
    ] {
        assert!(CONFIG.lines().any(|l| l == line), "{line}");
    }
    assert!(!CLIENT_NAME.to_lowercase().contains("viy"));
}

#[test]
fn the_app_server_starts_in_the_home_with_the_catalog() {
    let home = Home::new("/h/codex", "/opt/codex");
    let cmd = home.app_server(Some(Path::new("/h/codex/catalog.json")));
    let std = cmd.as_std();
    assert_eq!(std.get_program(), "/opt/codex");
    let args: Vec<_> = std
        .get_args()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        args,
        vec![
            "app-server",
            "-c",
            "model_catalog_json=\"/h/codex/catalog.json\""
        ]
    );
    let env: Vec<(String, Option<String>)> = std
        .get_envs()
        .map(|(k, v)| {
            (
                k.to_string_lossy().into_owned(),
                v.map(|v| v.to_string_lossy().into_owned()),
            )
        })
        .collect();
    assert!(env.contains(&("CODEX_HOME".into(), Some("/h/codex".into()))));
    assert!(env.contains(&("HOME".into(), Some("/h/codex".into()))));
    assert_eq!(std.get_current_dir(), Some(Path::new("/h/codex/work")));
}

#[test]
fn the_home_is_in_viys_state_folder() {
    let home = Home::in_state(Path::new("/s/viy"), Some(" "));
    assert_eq!(home, Home::new("/s/viy/codex", "codex"));
    assert_eq!(
        Home::in_state(Path::new("/s/viy"), Some("/opt/codex")).bin,
        PathBuf::from("/opt/codex")
    );
}
