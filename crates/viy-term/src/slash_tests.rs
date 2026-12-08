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

/// `/profile` offers the emails the chat gives for it and `add `, which
/// waits for the email to be typed; `/backend` its five (kb d208, d210, d211).
#[test]
fn profile_completes_the_chats_emails() {
    let emails = |command: &str| match command {
        "profile" => vec!["me@c.com".into(), "two@c.com".into(), "add ".into()],
        _ => Vec::new(),
    };
    let offers = |input: &str| completions_with(input, &emails);
    let texts =
        |input: &str| -> Vec<String> { offers(input).into_iter().map(|c| c.text).collect() };
    assert_eq!(
        texts("/profile "),
        ["/profile me@c.com", "/profile two@c.com", "/profile add "]
    );
    assert_eq!(texts("/profile t"), ["/profile two@c.com"]);
    assert_eq!(texts("/profile two@c.com"), Vec::<String>::new());
    let add = &offers("/profile a")[0];
    assert_eq!((add.label.as_str(), add.runs), ("add", false));
    assert!(offers("/profile m")[0].runs);
    assert_eq!(texts("/profile add "), Vec::<String>::new());
    assert_eq!(texts("/effort m"), ["/effort medium"]);
    assert_eq!(
        completions("/backend ")
            .into_iter()
            .map(|c| c.label)
            .collect::<Vec<_>>(),
        ["runpod", "nebius", "chatgpt", "claude", "abliteration"]
    );
    let profile = &completions("/prof")[0];
    assert_eq!(
        (profile.label.as_str(), profile.runs),
        ("/profile [email|add <email>]", true)
    );
}
