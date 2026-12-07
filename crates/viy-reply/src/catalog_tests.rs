use pretty_assertions::assert_eq;

use super::*;

fn model(slug: &str, listed: bool) -> Model {
    Model {
        slug: slug.into(),
        name: slug.to_uppercase(),
        description: format!("about {slug}"),
        efforts: vec!["low".into(), "high".into()],
        default_effort: Some("high".into()),
        context_window: Some(1000),
        listed,
        images: true,
        max_output: None,
    }
}

#[test]
fn a_catalog_finds_its_models_by_id_or_name() {
    let c = Catalog {
        models: vec![model("hidden", false), model("a", true), model("b", true)],
        ids_with_prefix: None,
        id_windows: Vec::new(),
    };
    assert_eq!(c.default_model().unwrap().slug, "a");
    assert_eq!(c.listed().count(), 2);
    assert_eq!(c.get("b").unwrap().slug, "b");
    assert_eq!(c.find("B").unwrap().slug, "b");
    assert_eq!(c.get("claude-x"), None);
    let b = c.get("b").unwrap();
    assert_eq!(b.effort_for("low"), Some("low".into()));
    assert_eq!(b.effort_for("xhigh"), Some("high".into()));
}

#[test]
fn ids_the_backend_takes_as_they_are_are_the_first_models_but_for_the_id() {
    let c = Catalog {
        models: vec![model("opus", true), model("haiku", true)],
        ids_with_prefix: Some("claude-".into()),
        id_windows: Vec::new(),
    };
    let full = c.find("claude-opus-5-5").unwrap();
    assert_eq!(
        full,
        Model {
            slug: "claude-opus-5-5".into(),
            name: "claude-opus-5-5".into(),
            description: String::new(),
            listed: false,
            ..model("opus", true)
        }
    );
    // Only an id: no bare prefix, nothing a shell or a flag would read.
    for not in [
        "claude-",
        "claude-Opus",
        "claude-opus 5",
        "claude-opus;x",
        "--claude-x",
    ] {
        assert_eq!(c.get(not), None, "{not}");
    }
}

/// An id the backend takes as it is holds the window its prefix gives,
/// else the first model's.
#[test]
fn an_id_taken_as_it_is_holds_its_prefixs_window() {
    let mut opus = model("opus", true);
    opus.context_window = Some(1_000_000);
    let c = Catalog {
        models: vec![opus],
        ids_with_prefix: Some("claude-".into()),
        id_windows: vec![
            ("claude-opus-4-7".into(), 1_000_000),
            ("claude-opus-4".into(), 200_000),
        ],
    };
    let window = |id: &str| c.get(id).unwrap().context_window;
    assert_eq!(window("claude-opus-4-6"), Some(200_000));
    assert_eq!(window("claude-opus-4-20250514"), Some(200_000));
    assert_eq!(window("claude-opus-4-7"), Some(1_000_000));
    assert_eq!(window("claude-opus-5-5"), Some(1_000_000));
    assert_eq!(c.get("opus").unwrap().context_window, Some(1_000_000));
}
