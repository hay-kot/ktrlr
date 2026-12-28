//! How an ask (`ktrl ask`) reads on its card, from the record the daemon keeps: who asks, and how a settled one ended.

use serde_json::Value;

/// Who asks. The card has the questions, so its title does not repeat the first one.
pub fn who_asks(ask: &Value) -> String {
    let count = ask["questions"].as_array().map_or(0, Vec::len);
    let verb = if ask["status"] == "pending" { "asks" } else { "asked" };
    match (ask["agent"].as_str(), count) {
        (Some(agent), 0 | 1) => format!("{agent} {verb}"),
        (Some(agent), _) => format!("{agent} {verb} {count} questions"),
        (None, 0 | 1) => "Question".to_owned(),
        (None, _) => format!("{count} questions"),
    }
}

/// What a settled ask says.
#[derive(Debug, PartialEq)]
pub struct Settled {
    /// Each question with what was picked and typed, none for a question that was skipped. None for an ask that nobody answered.
    pub questions: Vec<(String, Option<Vec<String>>)>,
    /// The note, the reply or the reason, with its name.
    pub words: Option<(&'static str, String)>,
    /// What happened, who did it and where.
    pub line: String,
    /// When, as the ask has it.
    pub at: Option<String>,
}

/// What a skipped question of an answered ask says in place of an answer.
pub const NOT_ANSWERED: &str = "Not answered";

pub fn settled(ask: &Value) -> Settled {
    let status = ask["status"].as_str().unwrap_or_default();
    let answered = status == "answered";
    let answer = |id: &Value| {
        let given = ask["answers"].as_array().into_iter().flatten().find(|a| &a["id"] == id);
        given.into_iter().flat_map(|a| a["picked"].as_array().into_iter().flatten().filter_map(Value::as_str).chain(a["other"].as_str())).map(str::to_owned).collect::<Vec<_>>()
    };
    let questions = ask["questions"].as_array().into_iter().flatten().map(|q| (q["question"].as_str().unwrap_or_default().to_owned(), answered.then(|| answer(&q["id"])))).collect();
    let by = &ask["settled_by"];
    let who = by.is_object().then(|| {
        let name = by["name"].as_str().unwrap_or(match by["kind"].as_str() {
            Some("person") => "you",
            Some("agent") => "an agent",
            _ => "a command line",
        });
        by["device"].as_str().map_or_else(|| format!(" by {name}"), |device| format!(" by {name} on {device}"))
    });
    let who = who.unwrap_or_default();
    let line = match status {
        "answered" => format!("Answered{who}"),
        "replied" => format!("Replied{who}"),
        "cancelled" => format!("Cancelled{who}, nobody answered"),
        "withdrawn" => format!("Withdrawn{who}, nobody answered"),
        "expired" => "Expired, nobody answered".to_owned(),
        _ => "Waiting for an answer".to_owned(),
    };
    let name = match status {
        "replied" => "Reply",
        "cancelled" | "withdrawn" => "Reason",
        _ => "Note",
    };
    let words = ask["note"].as_str().filter(|note| !note.is_empty()).map(|note| (name, note.to_owned()));
    Settled { questions, words, line, at: ask["settled_at"].as_str().map(str::to_owned) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_settled_ask_says_what_happened_and_who_did_it() {
        let at = "2026-12-28T14:30:00Z";
        let ask = |status: &str, more: Value| {
            let mut ask = json!({"status": status, "questions": [{"id": "q1", "question": "Which store?"}, {"id": "q2", "question": "Which checks?"}]});
            ask.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            settled(&ask)
        };
        let by = |kind: &str| json!({"settled_at": at, "settled_by": {"kind": kind}, "note": "later"});
        let unanswered = vec![("Which store?".to_owned(), None), ("Which checks?".to_owned(), None)];
        let says = |words: Option<&'static str>, line: &str, at: Option<&str>| Settled {
            questions: unanswered.clone(),
            words: words.map(|name| (name, "later".to_owned())),
            line: line.to_owned(),
            at: at.map(str::to_owned),
        };

        let answered = ask(
            "answered",
            json!({"settled_at": at, "settled_by": {"kind": "person", "name": "sam", "device": "phone"}, "note": "later",
            "answers": [{"id": "q1", "picked": [], "other": "a view"}]}),
        );
        assert_eq!(
            answered,
            Settled {
                questions: vec![("Which store?".into(), Some(vec!["a view".into()])), ("Which checks?".into(), Some(vec![]))],
                words: Some(("Note", "later".into())),
                line: "Answered by sam on phone".into(),
                at: Some(at.into()),
            }
        );
        let picked = ask("answered", json!({"answers": [{"id": "q1", "picked": ["Join table"]}, {"id": "q2", "picked": ["Unit", "Box"], "other": "iOS"}]}));
        assert_eq!(picked.questions[0].1, Some(vec!["Join table".to_owned()]));
        assert_eq!(picked.questions[1].1, Some(["Unit", "Box", "iOS"].map(str::to_owned).to_vec()));
        assert_eq!(ask("replied", by("person")), says(Some("Reply"), "Replied by you", Some(at)));
        assert_eq!(ask("cancelled", by("agent")), says(Some("Reason"), "Cancelled by an agent, nobody answered", Some(at)));
        assert_eq!(ask("cancelled", json!({})), says(None, "Cancelled, nobody answered", None));
        assert_eq!(ask("withdrawn", by("unknown")), says(Some("Reason"), "Withdrawn by a command line, nobody answered", Some(at)));
        assert_eq!(ask("expired", json!({"settled_at": at})), says(None, "Expired, nobody answered", Some(at)));
        assert_eq!(ask("pending", json!({})), says(None, "Waiting for an answer", None));
    }
}
