//! The "needs you" toast for a guest who asks to join a share. Deny and Allow run `share.deny` and `share.allow` on the share's machine.

use serde_json::{Value, json};

use super::state::{JoinRequest, RoleChange, clean_text, shown_name};

/// The toast's overlay id, so a guest answered somewhere else takes the toast away.
pub fn overlay_id(share: &str, guest: u8) -> String {
    format!("share-join-{share}-{guest}")
}

/// The notification a join request raises. Every field is plain text: the toast draws it as it is, never as markup.
pub fn toast(request: &JoinRequest) -> Value {
    let name = shown_name(&request.name);
    let words = request.words.iter().map(|w| shown_name(w)).collect::<Vec<_>>().join("-");
    let args = json!({ "share": request.share, "guest": request.guest });
    json!({
        "title": format!("{name} wants to join {}", request.agent),
        "body": format!("Joins as {}. Says they are {name}, and has your code. Anyone you gave the code to can pair, so allow only someone you meant to invite. Words: {words}.", request.role.label()),
        "level": "needs",
        "sticky": true,
        "actions": [
            { "label": "Deny", "name": "share.deny", "args": args },
            { "label": "Allow", "name": "share.allow", "args": args },
        ],
    })
}

/// The notification for a guest's role that a caller other than a person changed. It is plain text, like the join toast.
pub fn role_toast(change: &RoleChange) -> Value {
    json!({ "title": format!("{} made {} a {}", clean_text(&change.by), shown_name(&change.guest), change.role.label()), "level": "info" })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sharing::state::{NAME_LIMIT, Role, is_invisible};

    fn request(name: &str) -> JoinRequest {
        JoinRequest { share: "box/sh-1".into(), guest: 2, name: name.into(), words: vec!["lemon".into(), "orbit".into()], agent: "claude".into(), role: Role::Participant }
    }

    #[test]
    fn the_toast_says_who_asks_and_that_the_code_was_used() {
        let toast = toast(&request("Alex Kim"));
        assert_eq!(toast["title"], "Alex Kim wants to join claude");
        assert_eq!(
            toast["body"],
            "Joins as Participant. Says they are Alex Kim, and has your code. Anyone you gave the code to can pair, so allow only someone you meant to invite. Words: lemon-orbit."
        );
        assert_eq!(toast["level"], "needs");
        assert_eq!(toast["sticky"], true);
    }

    #[test]
    fn the_toast_names_the_role_the_guest_joins_with() {
        let mut viewer = request("Alex");
        viewer.role = Role::Viewer;
        assert!(toast_body(&viewer).starts_with("Joins as Viewer. Says they are Alex"), "{}", toast_body(&viewer));
    }

    #[test]
    fn a_role_changed_by_an_agent_says_who_made_whom_what() {
        let change = RoleChange { share: "local/sh-1".into(), guest: "Alex".into(), role: Role::Viewer, by: "claude in Fix login (s-1)".into() };
        assert_eq!(role_toast(&change)["title"], "claude in Fix login (s-1) made Alex a Viewer");
        assert_eq!(role_toast(&change)["level"], "info");
    }

    #[test]
    fn deny_then_allow_name_the_share_with_its_machine_and_the_guest() {
        let toast = toast(&request("Alex"));
        assert_eq!(toast["actions"][0], json!({ "label": "Deny", "name": "share.deny", "args": { "share": "box/sh-1", "guest": 2 } }));
        assert_eq!(toast["actions"][1], json!({ "label": "Allow", "name": "share.allow", "args": { "share": "box/sh-1", "guest": 2 } }));
    }

    #[test]
    fn a_name_loses_the_characters_that_turn_text_around_or_draw_nothing() {
        let toast = toast(&request("Al\u{202e}ex\u{200b} Kim\u{2066}\u{feff}"));
        assert_eq!(toast["title"], "Alex Kim wants to join claude");
        assert_eq!(
            toast["body"],
            "Joins as Participant. Says they are Alex Kim, and has your code. Anyone you gave the code to can pair, so allow only someone you meant to invite. Words: lemon-orbit."
        );
        let mut spoofed = request("Sam");
        spoofed.words = vec!["le\u{200d}mon".into(), "\u{202e}orbit".into()];
        let body = toast_body(&spoofed);
        assert!(body.contains("Words: lemon-orbit."), "{body}");
        assert!(body.chars().all(|c| !is_invisible(c) && !c.is_control()), "{body}");
        let capped = toast_body(&request(&"\u{200b}x".repeat(100)));
        assert_eq!(capped.matches('x').count(), NAME_LIMIT, "the cap counts the characters that stay: {capped}");
    }

    fn toast_body(request: &JoinRequest) -> String {
        toast(request)["body"].as_str().unwrap().to_owned()
    }

    #[test]
    fn a_name_stays_plain_text_and_short() {
        let toast = toast(&request("<b>Alex</b>\n[x](http://evil)"));
        assert_eq!(toast["title"], "<b>Alex</b>[x](http://evil) wants to join claude", "markup is kept as the characters it is, and a newline goes");
        assert!(toast["title"].as_str().is_some_and(|t| !t.contains('\n')));
        let long = "x".repeat(300);
        assert!(super::toast(&request(&long))["title"].as_str().is_some_and(|t| t.len() < 80));
        assert_eq!(super::toast(&request("  "))["title"], "A guest wants to join claude");
    }
}
