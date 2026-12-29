//! The "needs you" toast for a guest who asks to join a share. Deny and Allow run `share.deny` and `share.allow` on the share's machine.

use serde_json::{Value, json};

use super::state::{EditorNote, InviteEnd, InviteOff, JoinRequest, RoleChange, clean_effect, clean_message, clean_text, shown_name};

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
        "body": format!("Joins as {}. Says they are {name}, and has your invite. Anyone you gave it to can ask, so allow only someone you meant to invite. Words: {words}.", request.role.label()),
        "level": "needs",
        "actions": [
            { "label": "Deny", "name": "share.deny", "args": args },
            { "label": "Allow", "name": "share.allow", "args": args },
        ],
    })
}

/// The notification for a guest's role that a caller other than a person changed. It is plain text, like the join toast.
pub fn role_toast(change: &RoleChange) -> Value {
    json!({ "title": format!("{} made {} {}", clean_text(&change.by), shown_name(&change.guest), change.role.phrase()), "level": "info" })
}

/// The notification for news about an Editor. It is plain text, like the join toast.
pub fn editor_note_toast(note: &EditorNote) -> Value {
    match note {
        EditorNote::WaitsAgain { guest, .. } => json!({ "title": format!("{}'s messages wait for your approval again", shown_name(guest)), "level": "info" }),
        EditorNote::NotReached { guest, agent, reason, .. } => {
            json!({ "title": format!("{}'s message did not reach {}", shown_name(guest), crate::programs::name(agent)), "body": clean_message(reason), "level": "error" })
        }
    }
}

/// The question before a person makes a guest an Editor (.hive/design-docs/2026-12-21-sharing-roles-and-invites.html): what an Editor gets,
/// in the words the daemon wrote for this guest (`effect`, `Guest::editor_effect_line`). `waits_now` is the daemon's reason when an Editor of the share waits already, so the host reads that nothing
/// skips approval yet. The words name no program: the daemon says which modes ask.
pub fn editor_question(guest: &str, effect: &str, waits_now: Option<&str>) -> (String, String) {
    let guest = shown_name(guest);
    let effect = clean_effect(effect);
    let mut detail = if effect.is_empty() { format!("This computer's daemon did not say what an Editor gets. {guest}'s messages may wait for your approval.") } else { effect };
    if let Some(why) = waits_now.map(clean_message).filter(|why| !why.is_empty()) {
        detail.push_str(&format!(" Right now they wait: {}.", why.trim_start_matches("approval on: ")));
    }
    (format!("Make {guest} an Editor?"), detail)
}

/// The question a mode switch raises once per share, when an Editor's messages wait now that the agent does not ask and nobody said yes
/// (Hayden, #430). `effect` is the daemon's warning for this guest (`Guest::editor_effect_line`).
pub fn straight_question(guest: &str, effect: &str) -> (String, String) {
    (format!("Let {}'s messages go straight to the agent?", shown_name(guest)), clean_effect(effect))
}

/// The notification for an invite link that turned itself off. It is plain text, like the join toast.
pub fn invite_end_toast(end: &InviteEnd) -> Value {
    let agent = shown_name(&end.agent);
    let (title, body) = match end.why {
        InviteOff::Expired => (format!("Your invite to {agent} expired"), "Nobody can join with it now. Make a new invite if you still expect someone.".to_owned()),
        InviteOff::UsedUp => (format!("Your invite to {agent} is used up"), format!("It let in {} guests. Make a new invite for more.", end.uses)),
        InviteOff::Denials => {
            (format!("Your invite to {agent} is off"), format!("{} people who had the link were turned away or failed to join. Make a new invite if you still expect someone.", end.denials))
        }
        InviteOff::Off | InviteOff::Unknown => (format!("Your invite to {agent} is off"), "Nobody can join with it now.".to_owned()),
    };
    json!({ "title": title, "body": body, "level": "info" })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sharing::state::{NAME_LIMIT, Role};

    fn request(name: &str) -> JoinRequest {
        JoinRequest { share: "box/sh-1".into(), guest: 2, name: name.into(), words: vec!["lemon".into(), "orbit".into()], agent: "claude".into(), role: Role::Participant }
    }

    #[test]
    fn a_role_toast_uses_the_right_article_and_editor_news_names_the_guest_and_the_reason() {
        let change = |role| RoleChange { share: "local/sh-1".into(), guest: "Sam".into(), role, by: "claude in Fix login (s-1)".into() };
        assert_eq!(role_toast(&change(Role::Editor))["title"], "claude in Fix login (s-1) made Sam an Editor");
        assert_eq!(role_toast(&change(Role::Viewer))["title"], "claude in Fix login (s-1) made Sam a Viewer");
        let again = editor_note_toast(&EditorNote::WaitsAgain { share: "local/sh-1".into(), guest: "Sam".into(), id: 1 });
        assert_eq!((again["title"].as_str(), again["level"].as_str()), (Some("Sam's messages wait for your approval again"), Some("info")));
        let lost = editor_note_toast(&EditorNote::NotReached { share: "local/sh-1".into(), guest: "Sam".into(), agent: "codex".into(), reason: "codex is not running".into() });
        assert_eq!((lost["title"].as_str(), lost["body"].as_str(), lost["level"].as_str()), (Some("Sam's message did not reach Codex"), Some("codex is not running"), Some("error")));
    }

    #[test]
    fn the_editor_question_says_what_an_editors_words_do_and_names_no_program_of_its_own() {
        let effect =
            "What Sam Ortiz writes goes straight to codex on this computer, without your approval, while codex is in Read only. In any other mode, Sam Ortiz's messages wait for your approval.";
        let (title, detail) = editor_question("Sam Ortiz", effect, None);
        assert_eq!((title.as_str(), detail.as_str()), ("Make Sam Ortiz an Editor?", effect), "the confirm shows the daemon's words as they are");
        let (_, waiting) = editor_question("Sam", "pi has no mode where an Editor skips approval yet, so Sam's messages still wait for your approval.", Some("approval on: pi is in Auto"));
        assert!(waiting.ends_with(" Right now they wait: pi is in Auto."), "the reason an Editor waits tells the host it would wait now: {waiting}");
        let (_, hostile) = editor_question("Sam\u{202e}", "x\u{202e}y", None);
        assert!(!hostile.contains('\u{202e}'), "a guest's name and the daemon's words are cleaned");
        let (_, silent) = editor_question("Sam", "", None);
        assert_eq!(silent, "This computer's daemon did not say what an Editor gets. Sam's messages may wait for your approval.");
    }

    #[test]
    fn the_question_after_a_mode_switch_names_the_guest_and_shows_the_daemons_warning() {
        let (title, detail) = straight_question("Sam\u{202e}", "Sam can run commands and change files on this computer as you\u{202e}");
        assert_eq!(title, "Let Sam's messages go straight to the agent?");
        assert_eq!(detail, "Sam can run commands and change files on this computer as you");
    }

    #[test]
    fn the_toast_says_who_asks_and_that_the_code_was_used() {
        let toast = toast(&request("Alex Kim"));
        assert_eq!(toast["title"], "Alex Kim wants to join claude");
        assert_eq!(toast["body"], "Joins as Participant. Says they are Alex Kim, and has your invite. Anyone you gave it to can ask, so allow only someone you meant to invite. Words: lemon-orbit.");
        assert_eq!(toast["level"], "needs");
        assert!(toast["sticky"].is_null(), "it leaves like any toast: Needs you keeps the request");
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
    fn an_invite_that_turned_itself_off_says_why_in_plain_text() {
        let end = |why| InviteEnd { share: "local/sh-1".into(), agent: "claude".into(), why, uses: 4, denials: 5 };
        assert_eq!(invite_end_toast(&end(InviteOff::Expired))["title"], "Your invite to claude expired");
        assert_eq!(invite_end_toast(&end(InviteOff::UsedUp))["body"], "It let in 4 guests. Make a new invite for more.");
        assert_eq!(invite_end_toast(&end(InviteOff::Denials))["title"], "Your invite to claude is off");
        assert!(invite_end_toast(&end(InviteOff::Denials))["body"].as_str().is_some_and(|body| body.starts_with("5 people who had the link")));
        assert_eq!(invite_end_toast(&end(InviteOff::Expired))["level"], "info");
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
        assert_eq!(toast["body"], "Joins as Participant. Says they are Alex Kim, and has your invite. Anyone you gave it to can ask, so allow only someone you meant to invite. Words: lemon-orbit.");
        let mut spoofed = request("Sam");
        spoofed.words = vec!["le\u{200d}mon".into(), "\u{202e}orbit".into()];
        let body = toast_body(&spoofed);
        assert!(body.contains("Words: lemon-orbit."), "{body}");
        assert!(body.chars().all(|c| !ktrlr_proto::shown::is_hidden(c) && !c.is_control()), "{body}");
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
