//! A `ktrl ask` as the daemon keeps it, whole: every question, what the person should know to answer, and how it ended. Needs you
//! reads them from `ask.list`, and a feed's question card has its own joined in. Swift passes an [`Ask`] back to [`ask_answer`] and
//! [`ask_reply`], which build what `Hub::answer` sends.

use crate::model::parse_rfc3339_ms;
use crate::needs_you::Answer;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct AskOption {
    pub label: String,
    pub description: Option<String>,
    /// The agent would take it.
    pub recommended: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct AskQuestion {
    /// `q1`: what an ask of several questions is answered by.
    pub id: String,
    pub header: Option<String>,
    pub question: String,
    pub options: Vec<AskOption>,
    pub multi: bool,
    /// It takes a typed answer of the person's own.
    pub other: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct AskLink {
    /// None for a path on the ask's machine, which the phone cannot open.
    pub url: Option<String>,
    /// Its title, or its address without the scheme.
    pub words: String,
}

/// A question of a settled ask.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct AskAnswered {
    pub question: String,
    /// None when nobody answered the ask.
    pub answer: Option<String>,
}

/// How an ask ended, in the words the Mac app uses.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct AskEnd {
    pub questions: Vec<AskAnswered>,
    /// `Note: ...`, `Reply: ...` or `Reason: ...`.
    pub words: Option<String>,
    /// `Answered by sam on phone`.
    pub line: String,
    pub at_ms: Option<i64>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct Ask {
    pub id: String,
    pub machine: String,
    pub session: Option<String>,
    /// The session's name when it asked: the session can be gone by now.
    pub session_name: Option<String>,
    /// The agent that asks, by its name in the session.
    pub agent: Option<String>,
    pub terminal: Option<String>,
    /// Markdown.
    pub body: Option<String>,
    pub links: Vec<AskLink>,
    /// At least one.
    pub questions: Vec<AskQuestion>,
    pub at_ms: i64,
    /// None while it waits for an answer.
    pub end: Option<AskEnd>,
}

/// What the person chose for one question of an ask.
#[derive(Clone, Debug, Default, PartialEq, uniffi::Record)]
pub struct AskPicks {
    pub question: String,
    /// Indexes into the question's options.
    pub picks: Vec<u32>,
    pub text: Option<String>,
}

/// The answer to one question of several, as `ask.answer` takes it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct AskAnswerTo {
    pub id: String,
    pub answer: Vec<String>,
}

fn filled(value: &Value) -> Option<String> {
    value.as_str().filter(|text| !text.trim().is_empty()).map(str::to_owned)
}

fn rows(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

pub(crate) fn decode_options(question: &Value) -> Vec<AskOption> {
    rows(&question["options"]).map(|o| AskOption { label: o["label"].as_str().unwrap_or_default().to_owned(), description: filled(&o["description"]), recommended: o["recommended"] == true }).collect()
}

fn decode_link(link: &Value) -> Option<AskLink> {
    let url = filled(&link["url"])?;
    let words = filled(&link["title"]).unwrap_or_else(|| {
        let address = url.split_once("://").map_or(url.as_str(), |(_, rest)| rest);
        address.strip_prefix("www.").unwrap_or(address).trim_end_matches('/').to_owned()
    });
    Some(AskLink { url: ktrlr_card::can_open(&url).then_some(url), words })
}

fn decode_end(ask: &Value) -> AskEnd {
    let ktrlr_card::Settled { questions, words, line, at } = ktrlr_card::settled(ask);
    let one_line = |answers: Vec<String>| if answers.is_empty() { ktrlr_card::NOT_ANSWERED.to_owned() } else { answers.join(", ") };
    AskEnd {
        questions: questions.into_iter().map(|(question, answers)| AskAnswered { question, answer: answers.map(one_line) }).collect(),
        words: words.map(|(name, words)| format!("{name}: {words}")),
        line,
        at_ms: at.as_deref().and_then(parse_rfc3339_ms),
    }
}

/// An ask of the daemon, open or settled. None without a question: there is nothing to show or to answer.
pub(crate) fn decode_ask(row: &Value) -> Option<Ask> {
    let questions: Vec<AskQuestion> = rows(&row["questions"])
        .map(|q| AskQuestion {
            id: q["id"].as_str().unwrap_or_default().to_owned(),
            header: filled(&q["header"]),
            question: q["question"].as_str().unwrap_or_default().to_owned(),
            options: decode_options(q),
            multi: q["multi"] == true,
            other: q["other"] == true,
        })
        .collect();
    if questions.is_empty() {
        return None;
    }
    Some(Ask {
        id: row["id"].as_str().unwrap_or_default().to_owned(),
        machine: row["machine"].as_str().unwrap_or("local").to_owned(),
        session: filled(&row["session"]),
        session_name: filled(&row["session_name"]),
        agent: filled(&row["agent"]),
        terminal: filled(&row["terminal"]),
        body: filled(&row["body"]),
        links: rows(&row["links"]).filter_map(decode_link).collect(),
        questions,
        at_ms: row["created_at"].as_str().and_then(parse_rfc3339_ms).unwrap_or(0),
        end: row["status"].as_str().is_some_and(|status| status != "pending").then(|| decode_end(row)),
    })
}

/// The labels and typed text that answer one question. None when the daemon would refuse them.
fn answer_to(question: &AskQuestion, picks: &AskPicks) -> Option<Vec<String>> {
    let mut answer = picks.picks.iter().map(|&i| question.options.get(i as usize).map(|o| o.label.clone())).collect::<Option<Vec<String>>>()?;
    let text = picks.text.as_deref().map(str::trim).filter(|text| !text.is_empty());
    if text.is_some() && !question.other {
        return None;
    }
    answer.extend(text.map(str::to_owned));
    (question.multi || answer.len() <= 1).then_some(answer)
}

/// The answer to an ask, with the words beside it. A question without picks and text goes as not answered. None when no question has
/// an answer, when the ask is settled, or when the daemon would refuse one of the answers.
#[uniffi::export]
pub fn ask_answer(ask: Ask, picks: Vec<AskPicks>, note: Option<String>) -> Option<Answer> {
    if ask.end.is_some() || picks.iter().any(|p| !ask.questions.iter().any(|q| q.id == p.question)) {
        return None;
    }
    let note = note.map(|n| n.trim().to_owned()).filter(|n| !n.is_empty());
    let mut answers = Vec::new();
    for question in &ask.questions {
        let Some(picks) = picks.iter().find(|p| p.question == question.id) else { continue };
        let answer = answer_to(question, picks)?;
        if !answer.is_empty() {
            answers.push(AskAnswerTo { id: question.id.clone(), answer });
        }
    }
    if ask.questions.len() > 1 {
        return (!answers.is_empty()).then_some(Answer::AskEach { id: ask.id, answers, note });
    }
    answers.pop().map(|only| Answer::Ask { id: ask.id, options: only.answer, note })
}

/// Words back in place of an answer. It answers nothing: the agent reads that nobody chose. None without words or for a settled ask.
#[uniffi::export]
pub fn ask_reply(ask: Ask, text: String) -> Option<Answer> {
    let text = text.trim();
    (ask.end.is_none() && !text.is_empty()).then(|| Answer::AskReply { id: ask.id, text: text.to_owned() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hub::answer_call;
    use serde_json::json;

    fn two() -> Value {
        json!({"id": "box/ask-1", "machine": "box", "session": "box/s-1", "session_name": "menu", "agent": "claude", "status": "pending", "created_at": "2026-12-28T09:00:00Z",
            "body": "The **table** is large.", "links": [{"url": "https://www.example.com/plan/"}, {"url": "/srv/plan.md", "title": "The plan"}],
            "questions": [
                {"id": "q1", "question": "Which store?", "header": "Store", "options": [{"label": "Table", "recommended": true}, {"label": "JSON (Recommended)"}], "other": true},
                {"id": "q2", "question": "Which checks?", "options": [{"label": "Unit"}, {"label": "Box"}], "multi": true, "other": false}]})
    }

    fn picks(question: &str, picks: &[u32], text: Option<&str>) -> AskPicks {
        AskPicks { question: question.into(), picks: picks.to_vec(), text: text.map(str::to_owned) }
    }

    #[test]
    fn an_ask_keeps_every_question_its_words_and_its_links() {
        let ask = decode_ask(&two()).unwrap();
        assert_eq!(ask.questions.iter().map(|q| (q.id.as_str(), q.multi, q.other)).collect::<Vec<_>>(), [("q1", false, true), ("q2", true, false)]);
        assert_eq!(ask.questions[0].options.iter().map(|o| o.recommended).collect::<Vec<_>>(), [true, false], "only the flag recommends");
        assert_eq!((ask.body.as_deref(), ask.session_name.as_deref()), (Some("The **table** is large."), Some("menu")));
        let links: Vec<_> = ask.links.iter().map(|l| (l.words.as_str(), l.url.as_deref())).collect();
        assert_eq!(links, [("example.com/plan", Some("https://www.example.com/plan/")), ("The plan", None)]);
        assert_eq!(ask.end, None);
    }

    #[test]
    fn an_ask_without_questions_is_nothing() {
        for questions in [json!([]), Value::Null] {
            let mut row = two();
            row["questions"] = questions;
            assert_eq!(decode_ask(&row), None);
        }
    }

    #[test]
    fn a_settled_ask_says_how_it_ended_and_takes_no_answer() {
        let mut row = two();
        row["status"] = json!("answered");
        row["answers"] = json!([{"id": "q1", "picked": ["Table"]}]);
        row["note"] = json!("Keep the old one.");
        row["settled_by"] = json!({"kind": "person", "name": "sam", "device": "phone"});
        row["settled_at"] = json!("1970-01-01T00:00:01Z");
        let ask = decode_ask(&row).unwrap();
        let end = ask.end.clone().unwrap();
        assert_eq!(end.questions.iter().map(|q| q.answer.as_deref()).collect::<Vec<_>>(), [Some("Table"), Some("Not answered")]);
        assert_eq!((end.words.as_deref(), end.line.as_str(), end.at_ms), (Some("Note: Keep the old one."), "Answered by sam on phone", Some(1000)));
        assert_eq!(ask_answer(ask.clone(), vec![picks("q1", &[0], None)], None), None);
        assert_eq!(ask_reply(ask, "later".into()), None);
    }

    #[test]
    fn several_questions_go_in_one_call_by_id_with_the_note() {
        let ask = decode_ask(&two()).unwrap();
        let call = |given: Vec<AskPicks>, note: Option<&str>| ask_answer(ask.clone(), given, note.map(str::to_owned)).and_then(|a| answer_call(&a));
        let both = call(vec![picks("q2", &[0, 1], None), picks("q1", &[], Some(" a view "))], Some(" soon "));
        let answers = json!([{"id": "q1", "answer": ["a view"]}, {"id": "q2", "answer": ["Unit", "Box"]}]);
        assert_eq!(both, Some(("ask.answer", json!({"id": "box/ask-1", "answers": answers, "note": "soon"}))));
        let one = call(vec![picks("q1", &[0], None), picks("q2", &[], None)], Some("  "));
        assert_eq!(one, Some(("ask.answer", json!({"id": "box/ask-1", "answers": [{"id": "q1", "answer": ["Table"]}]}))), "a question left out counts as not answered");
        for refused in [
            vec![],
            vec![picks("q1", &[], None)],
            vec![picks("q1", &[0, 1], None)],
            vec![picks("q1", &[0], Some("x"))],
            vec![picks("q2", &[], Some("x"))],
            vec![picks("q1", &[7], None)],
            vec![picks("q9", &[0], None)],
        ] {
            assert_eq!(call(refused.clone(), Some("a note is no answer")), None, "{refused:?}");
        }
    }

    #[test]
    fn one_question_goes_as_the_daemons_before_several_questions_take_it() {
        let mut row = two();
        row["questions"].as_array_mut().unwrap().truncate(1);
        let ask = decode_ask(&row).unwrap();
        let answer = ask_answer(ask.clone(), vec![picks("q1", &[1], None)], None).unwrap();
        assert_eq!(answer_call(&answer), Some(("ask.answer", json!({"id": "box/ask-1", "answer": ["JSON (Recommended)"]}))));
        let reply = ask_reply(ask.clone(), " Ask me tomorrow. ".into()).unwrap();
        assert_eq!(answer_call(&reply), Some(("ask.reply", json!({"id": "box/ask-1", "text": "Ask me tomorrow."}))));
        assert_eq!(ask_reply(ask, "  ".into()), None);
    }
}
