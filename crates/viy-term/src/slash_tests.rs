use pretty_assertions::assert_eq;

use super::*;

fn texts(input: &str) -> Vec<String> {
    completions(input).into_iter().map(|c| c.text).collect()
}

#[test]
fn names_complete_from_their_start() {
    assert_eq!(texts("/re"), ["/rename ", "/rewind ", "/resume ", "/reap "]);
    assert_eq!(texts("/sta"), ["/stats", "/status"]);
    assert_eq!(texts("/stats"), Vec::<String>::new(), "typed out");
    assert_eq!(texts("hello"), Vec::<String>::new());
    assert_eq!(completions("/").len(), COMMANDS.len());
}

#[test]
fn values_complete_after_the_command() {
    assert_eq!(
        texts("/mode "),
        ["/mode normal", "/mode auto", "/mode yolo"]
    );
    assert_eq!(texts("/effort m"), ["/effort medium"]);
    assert_eq!(texts("/think o"), ["/think on", "/think off"]);
    assert_eq!(texts("/rename x"), Vec::<String>::new(), "free text");
    assert_eq!(texts("/mode auto"), Vec::<String>::new());
    assert_eq!(texts("/compact full x"), Vec::<String>::new());
    assert_eq!(texts("/mo\nde"), Vec::<String>::new());
}

#[test]
fn the_popup_shows_arguments_and_help() {
    let offer = &completions("/mod")[0];
    assert_eq!(offer.label, "/mode [normal|auto|yolo]");
    assert_eq!(offer.about, "who answers the approver's questions");
}

/// `/backend` offers the profiles the chat knows beside the fixed values,
/// each a backend and an email (kb d207), on the second word too.
#[test]
fn backend_completes_the_chats_profiles() {
    let profiles = |command: &str| match command {
        "backend" => vec!["claude me@c.com".into(), "chatgpt work@y.com".into()],
        _ => Vec::new(),
    };
    let texts = |input: &str| -> Vec<String> {
        completions_with(input, Some(&profiles))
            .into_iter()
            .map(|c| c.text)
            .collect()
    };
    assert_eq!(
        texts("/backend cl"),
        ["/backend claude", "/backend claude me@c.com"]
    );
    assert_eq!(texts("/backend claude "), ["/backend claude me@c.com"]);
    assert_eq!(texts("/backend chatgpt w"), ["/backend chatgpt work@y.com"]);
    assert_eq!(texts("/backend claude me@c.com"), Vec::<String>::new());
    assert_eq!(texts("/effort m"), ["/effort medium"]);
    // Without the chat's, the fixed ones.
    assert_eq!(
        completions("/backend ")
            .into_iter()
            .map(|c| c.label)
            .collect::<Vec<_>>(),
        ["pod", "chatgpt", "claude"]
    );
}
