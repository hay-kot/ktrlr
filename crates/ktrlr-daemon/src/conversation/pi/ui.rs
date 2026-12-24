//! What pi's extensions ask of the screen, in the `extension_ui_request` records of its structured mode
//! (`docs/rpc-extension-ui.md`): dialogs that wait for an answer, notices, status texts and widgets of text lines.

use serde_json::{Value, json};

use super::super::ExtensionUi;

/// Widgets an extension fills with data for a program that reads the stream, not with lines for a person.
const DATA_WIDGETS: [&str; 2] = ["subagent-async", "ktrlr-subagents"];

/// The longest key, status text and widget a view carries: every change of them goes to every client whole.
const MAX_KEY: usize = 80;
const MAX_STATUS: usize = 200;
const MAX_WIDGET: usize = 16 * 1024;

/// The one question of a pi dialog, in codex's shape. A select offers its options only, a confirm Yes and No, an input
/// takes typed text, and an editor takes text of several lines that starts as its `prefill`.
pub(super) fn dialog_question(method: &str, request: &Value) -> Value {
    let title = plain(request["title"].as_str().unwrap_or_default());
    // An answer names its option by the label, so the labels stay as pi wrote them.
    let labels: Vec<&str> = match method {
        "select" => request["options"].as_array().into_iter().flatten().filter_map(Value::as_str).collect(),
        "confirm" => vec!["Yes", "No"],
        _ => Vec::new(),
    };
    let question = match request["message"].as_str().filter(|m| !m.is_empty()) {
        Some(message) if method == "confirm" => format!("{title}\n\n{}", plain(message)),
        _ => title,
    };
    let options: Vec<Value> = labels.iter().map(|label| json!({ "label": label, "description": "" })).collect();
    let mut asked = json!({ "id": "answer", "header": "pi", "question": question, "options": options, "multiSelect": false, "isOther": matches!(method, "input" | "editor") });
    if method == "editor" {
        asked["multiline"] = json!(true);
        asked["prefill"] = json!(request["prefill"].as_str().unwrap_or_default());
    }
    asked
}

/// The words of a `notify`, as pi's own terminal puts them; None when it says nothing.
pub(super) fn notice(request: &Value) -> Option<String> {
    let message = plain(request["message"].as_str()?);
    let message = message.trim();
    let lead = match request["notifyType"].as_str() {
        Some("error") => "Error: ",
        Some("warning") => "Warning: ",
        _ => "",
    };
    (!message.is_empty()).then(|| format!("{lead}{message}"))
}

/// What a `setStatus` or `setWidget` changes; None for any other request and for a widget that is data.
pub(super) fn shown(request: &Value) -> Option<ExtensionUi> {
    let key = |name: &str| Some(super::super::clip_words(&plain(request[name].as_str()?), MAX_KEY));
    let text = |text: String, max: usize| Some(super::super::clip_words(&text, max)).filter(|t| !t.is_empty());
    match request["method"].as_str()? {
        "setStatus" => {
            let words = plain(request["statusText"].as_str().unwrap_or_default());
            Some(ExtensionUi::Status { key: key("statusKey")?, text: text(words.split_whitespace().collect::<Vec<_>>().join(" "), MAX_STATUS) })
        }
        "setWidget" => {
            let key = key("widgetKey").filter(|key| !DATA_WIDGETS.contains(&key.as_str()))?;
            let lines: Vec<String> = request["widgetLines"].as_array().into_iter().flatten().filter_map(Value::as_str).map(|line| plain(line).trim_end().to_owned()).collect();
            let body = lines.join("\n");
            Some(ExtensionUi::Widget { key, text: Some(super::clip(body.trim_matches('\n'), MAX_WIDGET)).filter(|t| !t.trim().is_empty()) })
        }
        _ => None,
    }
}

/// `text` without what only a terminal reads: colours, links and other escape sequences, and control characters.
pub(super) fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        let introducer = match c {
            '\u{1b}' => chars.next(),
            '\u{9b}' => Some('['),
            '\u{9d}' => Some(']'),
            '\n' | '\t' => {
                out.push(c);
                continue;
            }
            c => {
                if !c.is_control() {
                    out.push(c);
                }
                continue;
            }
        };
        match introducer {
            // Parameters, then one final byte.
            Some('[') => while chars.next().is_some_and(|c| !('@'..='~').contains(&c)) {},
            // A string that a bell or ESC \ ends: a link, a title, an image.
            Some(']' | 'P' | '_' | '^' | 'X') => {
                while let Some(c) = chars.next() {
                    if c == '\u{7}' || c == '\u{9c}' || c == '\u{1b}' && chars.next_if_eq(&'\\').is_some() {
                        break;
                    }
                }
            }
            // A character set or the like: ESC, intermediates, one final byte.
            Some(' '..='/') => while chars.next().is_some_and(|c| (' '..='/').contains(&c)) {},
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_sequences_go_and_the_words_and_lines_stay() {
        assert_eq!(plain("\u{1b}[1;38;5;12mBuild\u{1b}[0m ok\r\n\tnext"), "Build ok\n\tnext");
        assert_eq!(plain("see \u{1b}]8;;https://example.com\u{7}the page\u{1b}]8;;\u{1b}\\ now"), "see the page now");
        assert_eq!(plain("\u{1b}(Ba\u{9b}31mb\u{1b}Mc [31m"), "abc [31m", "text that only looks like a sequence stays");
        assert_eq!(plain("cut \u{1b}[3"), "cut ");
    }

    #[test]
    fn a_notice_says_how_bad_it_is_as_pi_does_and_an_empty_one_is_none() {
        assert_eq!(notice(&json!({"message": "\u{1b}[2mSaved\u{1b}[0m", "notifyType": "info"})).as_deref(), Some("Saved"));
        assert_eq!(notice(&json!({"message": "Blocked", "notifyType": "warning"})).as_deref(), Some("Warning: Blocked"));
        assert_eq!(notice(&json!({"message": "No key", "notifyType": "error"})).as_deref(), Some("Error: No key"));
        assert_eq!(notice(&json!({"message": " \u{1b}[0m"})), None);
    }

    #[test]
    fn a_key_is_short_and_plain() {
        let key = format!("\u{1b}[31m{}", "k".repeat(500));
        let short = format!("{}\u{2026}", "k".repeat(MAX_KEY));
        assert_eq!(shown(&json!({"method": "setStatus", "statusKey": key, "statusText": "a"})), Some(ExtensionUi::Status { key: short.clone(), text: Some("a".into()) }));
        assert_eq!(shown(&json!({"method": "setWidget", "widgetKey": key, "widgetLines": ["a"]})), Some(ExtensionUi::Widget { key: short, text: Some("a".into()) }));
    }

    #[test]
    fn a_widget_of_data_is_not_shown_and_an_empty_one_clears() {
        let widget = |key: &str, lines: Value| shown(&json!({"method": "setWidget", "widgetKey": key, "widgetLines": lines}));
        for key in DATA_WIDGETS {
            assert_eq!(widget(key, json!(["{\"runs\":[]}"])), None, "{key}");
        }
        let text = |text: Option<&str>| Some(ExtensionUi::Widget { key: "todo".into(), text: text.map(str::to_owned) });
        assert_eq!(widget("todo", json!(["", "\u{1b}[32m[x]\u{1b}[0m Read  ", "  [ ] Write", ""])), text(Some("[x] Read\n  [ ] Write")));
        assert_eq!((widget("todo", Value::Null), widget("todo", json!([])), widget("todo", json!(["", " "]))), (text(None), text(None), text(None)));
    }

    #[test]
    fn a_status_is_one_line_and_none_clears_it() {
        let status = |text: Value| shown(&json!({"method": "setStatus", "statusKey": "ci", "statusText": text}));
        assert_eq!(status(json!("\u{1b}[33mCI:\u{1b}[0m\n 2  of 5")), Some(ExtensionUi::Status { key: "ci".into(), text: Some("CI: 2 of 5".into()) }));
        assert_eq!(status(Value::Null), Some(ExtensionUi::Status { key: "ci".into(), text: None }));
        assert_eq!(shown(&json!({"method": "setTitle", "title": "pi"})), None);
    }
}
