use pretty_assertions::assert_eq;
use viy_protocol::QuestionKind;

use super::*;
use crate::question::kind_label;

#[test]
fn the_bodies() {
    assert_eq!(Notification::ResponseReady.body(), "Response ready.");
    let what = kind_label(Some(QuestionKind::Network));
    assert_eq!(
        Notification::ActionRequired { what }.body(),
        "Action required: network access."
    );
    assert_eq!(
        Notification::ActionRequired {
            what: "hidden input"
        }
        .body(),
        "Action required: hidden input."
    );
    assert_eq!(Notification::SUMMARY, "viy");
}
