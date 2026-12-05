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
    }
}

#[test]
fn a_catalog_finds_its_models_by_id_or_name() {
    let c = Catalog {
        models: vec![model("hidden", false), model("a", true), model("b", true)],
        ids_with_prefix: None,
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
