use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;

use pretty_assertions::assert_eq;
use viy_testkit::scratch::ScratchDir;

use super::*;

fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[test]
fn every_secret_is_a_config_key_and_named_as_one() {
    for spec in &SPECS {
        assert!(check_name(spec.name).is_ok(), "{}", spec.name);
        assert!(
            crate::DEFAULTS
                .iter()
                .any(|(k, v)| *k == spec.name && v.is_empty()),
            "{} is not an empty default, so the environment could not set it",
            spec.name
        );
        // The redaction of chats and logs masks it by its name.
        assert!(crate::redact::is_secret_name(spec.name), "{}", spec.name);
    }
}

#[test]
fn the_store_keeps_values_owner_only_and_forgets_them() {
    let scratch = ScratchDir::new("secrets").unwrap();
    let store = Store::at(scratch.path().join("state/viy"));
    assert_eq!(store.get("RUNPOD_API_KEY").unwrap(), None);
    assert!(store.values().unwrap().is_empty());

    store.set("RUNPOD_API_KEY", "  rpa_first\n").unwrap();
    store.set("HF_TOKEN", "hf_x").unwrap();
    assert_eq!(
        store.get("RUNPOD_API_KEY").unwrap(),
        Some("rpa_first".to_string())
    );
    store.set("RUNPOD_API_KEY", "rpa_second").unwrap();
    assert_eq!(
        store.values().unwrap().into_iter().collect::<Vec<_>>(),
        [
            ("HF_TOKEN".to_string(), "hf_x".to_string()),
            ("RUNPOD_API_KEY".to_string(), "rpa_second".to_string()),
        ]
    );
    assert_eq!(mode(&store.file()), 0o600);
    assert_eq!(mode(&scratch.path().join("state/viy")), 0o700);
    let text = fs::read_to_string(store.file()).unwrap();
    assert!(text.contains("\"version\": 1"), "{text}");

    assert!(store.remove("HF_TOKEN").unwrap());
    assert!(!store.remove("HF_TOKEN").unwrap());
    assert_eq!(store.get("HF_TOKEN").unwrap(), None);
    // Only the file and its lock: no temporary left behind.
    let mut names: Vec<_> = fs::read_dir(scratch.path().join("state/viy"))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    assert_eq!(names, ["secrets.json", "secrets.lock"]);
}

#[test]
fn an_empty_value_or_a_bad_name_is_refused() {
    let scratch = ScratchDir::new("secrets").unwrap();
    let store = Store::at(scratch.path());
    let err = store.set("HF_TOKEN", " \n").unwrap_err();
    assert_eq!(err.to_string(), "HF_TOKEN: an empty value is not kept");
    for name in ["", "hf_token", "HF-TOKEN", "A B"] {
        assert!(store.set(name, "v").is_err(), "{name:?}");
    }
    assert!(!store.file().exists());
}

#[test]
fn a_damaged_or_newer_store_is_an_error_naming_the_file() {
    let scratch = ScratchDir::new("secrets").unwrap();
    let store = Store::at(scratch.path());
    fs::write(store.file(), "{not json").unwrap();
    let err = store.get("HF_TOKEN").unwrap_err();
    assert!(
        err.to_string()
            .starts_with(&format!("{}: ", store.file().display()))
    );
    fs::write(store.file(), r#"{"version": 2, "secrets": {}}"#).unwrap();
    let err = store.values().unwrap_err();
    assert!(
        err.to_string()
            .ends_with("version 2 is newer than this viy reads (1)")
    );
    // Nothing is written over a file this viy cannot read.
    assert!(store.set("HF_TOKEN", "hf_x").is_err());
    assert_eq!(
        fs::read_to_string(store.file()).unwrap(),
        r#"{"version": 2, "secrets": {}}"#
    );
}

#[test]
fn get_or_make_makes_a_value_once() {
    let scratch = ScratchDir::new("secrets").unwrap();
    let store = Store::at(scratch.path());
    let made = store
        .get_or_make("VLLM_API_KEY", || Ok("sk-made".into()))
        .unwrap();
    assert_eq!(made, "sk-made");
    let again = store
        .get_or_make("VLLM_API_KEY", || panic!("made twice"))
        .unwrap();
    assert_eq!(again, "sk-made");
    assert!(store.get_or_make("HF_TOKEN", || Ok(" ".into())).is_err());
    assert_eq!(store.get("HF_TOKEN").unwrap(), None);
}

#[test]
fn concurrent_writers_keep_each_others_secrets() {
    let scratch = ScratchDir::new("secrets").unwrap();
    let dir = scratch.path().to_path_buf();
    let threads: Vec<_> = (0..8)
        .map(|i| {
            let store = Store::at(&dir);
            std::thread::spawn(move || {
                for j in 0..10 {
                    store.set(&format!("S{i}_{j}"), "value").unwrap();
                }
            })
        })
        .collect();
    for t in threads {
        t.join().unwrap();
    }
    assert_eq!(Store::at(&dir).values().unwrap().len(), 80);
}

#[test]
fn find_takes_the_environment_then_the_store_then_the_config_file() {
    let scratch = ScratchDir::new("secrets").unwrap();
    let paths = Paths::under(scratch.path());
    fs::create_dir_all(paths.config_dir()).unwrap();
    fs::write(
        paths.config_file(),
        "RUNPOD_API_KEY=rpa_file\nHF_TOKEN=\nPOD_NAME=p\n",
    )
    .unwrap();
    let env: HashMap<&str, &str> = HashMap::from([("RUNPOD_API_KEY", "rpa_env")]);
    let env = |name: &str| env.get(name).map(ToString::to_string);
    let none = |_: &str| None;

    assert_eq!(
        find(&paths, "RUNPOD_API_KEY", none).unwrap(),
        Some(("rpa_file".into(), Source::ConfigFile))
    );
    Store::new(&paths)
        .set("RUNPOD_API_KEY", "rpa_store")
        .unwrap();
    assert_eq!(
        find(&paths, "RUNPOD_API_KEY", none).unwrap(),
        Some(("rpa_store".into(), Source::Store))
    );
    assert_eq!(
        find(&paths, "RUNPOD_API_KEY", env).unwrap(),
        Some(("rpa_env".into(), Source::Environment))
    );
    // An empty line and an empty variable are no value.
    assert_eq!(
        find(&paths, "HF_TOKEN", |_| Some(" ".into())).unwrap(),
        None
    );
    assert_eq!(
        in_config_file(&paths)
            .unwrap()
            .into_iter()
            .collect::<Vec<_>>(),
        [("RUNPOD_API_KEY".to_string(), "rpa_file".to_string())]
    );
}
