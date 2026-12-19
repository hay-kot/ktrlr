//! The "needs you" toast for a guest who asks to join a share. Deny and Allow run `share.deny` and `share.allow` on the share's machine.

use serde_json::{Value, json};

use super::state::JoinRequest;

/// The most characters of a guest's name a toast shows. The daemon already cleans names; a long one still must not fill the card.
const NAME_LIMIT: usize = 40;

/// The toast's overlay id, so a guest answered somewhere else takes the toast away.
pub fn overlay_id(share: &str, guest: u8) -> String {
    format!("share-join-{share}-{guest}")
}

fn shown_name(name: &str) -> String {
    let clean: String = name.chars().filter(|c| !c.is_control()).take(NAME_LIMIT).collect();
    let clean = clean.trim();
    if clean.is_empty() { "A guest".to_owned() } else { clean.to_owned() }
}

/// The notification a join request raises. Every field is plain text: the toast draws it as it is, never as markup.
pub fn toast(request: &JoinRequest) -> Value {
    let name = shown_name(&request.name);
    let words = request.words.iter().map(|w| shown_name(w)).collect::<Vec<_>>().join("-");
    let args = json!({ "share": request.share, "guest": request.guest });
    json!({
        "title": format!("{name} wants to join {}", request.agent),
        "body": format!("Says they are {name}. Words: {words}. Ask them to read theirs if you are not sure who this is."),
        "level": "needs",
        "sticky": true,
        "actions": [
            { "label": "Deny", "name": "share.deny", "args": args },
            { "label": "Allow", "name": "share.allow", "args": args },
        ],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(name: &str) -> JoinRequest {
        JoinRequest { share: "box/sh-1".into(), guest: 2, name: name.into(), words: vec!["lemon".into(), "orbit".into()], agent: "claude".into() }
    }

    #[test]
    fn the_toast_says_who_asks_and_the_words_in_the_designs_sentences() {
        let toast = toast(&request("Alex Kim"));
        assert_eq!(toast["title"], "Alex Kim wants to join claude");
        assert_eq!(toast["body"], "Says they are Alex Kim. Words: lemon-orbit. Ask them to read theirs if you are not sure who this is.");
        assert_eq!(toast["level"], "needs");
        assert_eq!(toast["sticky"], true);
    }

    #[test]
    fn deny_then_allow_name_the_share_with_its_machine_and_the_guest() {
        let toast = toast(&request("Alex"));
        assert_eq!(toast["actions"][0], json!({ "label": "Deny", "name": "share.deny", "args": { "share": "box/sh-1", "guest": 2 } }));
        assert_eq!(toast["actions"][1], json!({ "label": "Allow", "name": "share.allow", "args": { "share": "box/sh-1", "guest": 2 } }));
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
