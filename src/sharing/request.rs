//! The "needs you" toast for a guest who asks to join a share. Deny and Allow run `share.deny` and `share.allow` on the share's machine.

use serde_json::{Value, json};

use super::state::JoinRequest;

/// The most characters of a guest's name a toast shows. The daemon already cleans names; a long one still must not fill the card.
const NAME_LIMIT: usize = 40;

/// The toast's overlay id, so a guest answered somewhere else takes the toast away.
pub fn overlay_id(share: &str, guest: u8) -> String {
    format!("share-join-{share}-{guest}")
}

/// Characters that draw nothing or turn the text around them (Unicode category Cf and the line and paragraph separators): a bidi
/// override or a zero-width space would let a guest's name pass for another's in the card that asks the host to let them in.
fn is_invisible(c: char) -> bool {
    matches!(c,
        '\u{00AD}' | '\u{0600}'..='\u{0605}' | '\u{061C}' | '\u{06DD}' | '\u{070F}' | '\u{0890}'..='\u{0891}' | '\u{08E2}' | '\u{180E}'
        | '\u{200B}'..='\u{200F}' | '\u{2028}'..='\u{202E}' | '\u{2060}'..='\u{2064}' | '\u{2066}'..='\u{206F}' | '\u{FEFF}' | '\u{FFF9}'..='\u{FFFB}'
        | '\u{110BD}' | '\u{110CD}' | '\u{13430}'..='\u{1343F}' | '\u{1BCA0}'..='\u{1BCA3}' | '\u{1D173}'..='\u{1D17A}' | '\u{E0001}' | '\u{E0020}'..='\u{E007F}')
}

fn shown_name(name: &str) -> String {
    let clean: String = name.chars().filter(|c| !c.is_control() && !is_invisible(*c)).take(NAME_LIMIT).collect();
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
    fn a_name_loses_the_characters_that_turn_text_around_or_draw_nothing() {
        let toast = toast(&request("Al\u{202e}ex\u{200b} Kim\u{2066}\u{feff}"));
        assert_eq!(toast["title"], "Alex Kim wants to join claude");
        assert_eq!(toast["body"], "Says they are Alex Kim. Words: lemon-orbit. Ask them to read theirs if you are not sure who this is.");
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
