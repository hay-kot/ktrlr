//! Asks: a question an agent puts to the person, with options to pick, kept by the daemon of the session's machine.
//! Every surface answers the same record: the conversation view's card, the strip over an agent's terminal, the bell.

use clap::Args;
use ktrlr_kernel::Timestamp;
use ktrlr_proto::{ErrorKind, RpcError};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::core::tasks::is_false;
use crate::{Effect, Layer, Op, Spec, Validate};

const TOOLSET: &str = "ask";

/// Seconds `ask.create` and `ask.wait` hold their reply for an answer when the call gives no `wait`. Below codex's
/// 60 s MCP tool timeout, so the agent gets `pending` back, not a timeout.
pub const DEFAULT_WAIT_S: f64 = ktrlr_proto::ASK_WAIT_DEFAULT_S;
/// The longest `wait` a call may ask for.
pub const MAX_WAIT_S: f64 = 3600.0;
/// The most options an ask may offer.
pub const MAX_OPTIONS: usize = 8;
/// The longest question, in characters.
pub const MAX_QUESTION: usize = 2000;
/// The most questions one ask may carry.
pub const MAX_QUESTIONS: usize = 8;
/// The longest option label, header and typed answer, in characters.
pub const MAX_LABEL: usize = 200;
pub const MAX_HEADER: usize = 24;
/// The longest option description, in characters.
pub const MAX_DESCRIPTION: usize = 4000;
/// The most labels and typed texts one `ask.answer` may carry: every option of every question, and a typed text for each.
pub const MAX_ANSWERS: usize = MAX_QUESTIONS * (MAX_OPTIONS + 1);
/// The longest terminal address, in characters.
const MAX_TERMINAL: usize = 200;
/// The shortest and longest time an ask may give before it expires, in seconds.
pub const MIN_EXPIRES_S: u64 = 60;
pub const MAX_EXPIRES_S: u64 = 7 * 24 * 3600;
/// When an ask with no session expires if the call does not say: nothing else would end it.
pub const DEFAULT_EXPIRES_S: u64 = 24 * 3600;
/// The longest body, reply and note, in bytes.
pub const MAX_TEXT: usize = 16 << 10;
/// The most links one ask may carry.
pub const MAX_LINKS: usize = 8;
/// The longest link, in characters.
const MAX_URL: usize = 4000;

fn invalid(message: impl Into<String>) -> RpcError {
    RpcError::new(ErrorKind::Invalid, message)
}

/// One option of an ask.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AskOption {
    pub label: String,
    /// At most 4000 characters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The option you would take.
    #[serde(default, skip_serializing_if = "is_false")]
    pub recommended: bool,
}

/// Something the person may want to read before they answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AskLink {
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

/// One question of an ask, as `ask.create` takes it in `questions`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AskQuestionIn {
    /// The question, one or two sentences.
    pub question: String,
    /// A short tag shown before the question, such as `Storage`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header: Option<String>,
    /// The options to pick from, 2 to 8.
    pub options: Vec<AskOption>,
    /// Let the person pick several options.
    #[serde(default, skip_serializing_if = "is_false")]
    pub multi: bool,
    /// Whether the person may type an answer of their own. Default: true.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub other: Option<bool>,
}

/// One question of an ask as the daemon keeps it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AskQuestion {
    /// `q1`, `q2` and so on, in the order asked. `ask.answer` names a question by it.
    pub id: String,
    pub question: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header: Option<String>,
    pub options: Vec<AskOption>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub multi: bool,
    pub other: bool,
}

/// What the person answered to one question of an ask.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AskAnswered {
    /// The question's id, `q1`.
    pub id: String,
    pub question: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header: Option<String>,
    /// The labels of the picked options. Empty when the person typed an answer or left the question out.
    pub picked: Vec<String>,
    /// The text the person typed in place of, or beside, a pick.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub other: Option<String>,
}

/// The id of the question at `index` (from 0) of an ask.
pub fn question_id(index: usize) -> String {
    format!("q{}", index + 1)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AskStatus {
    /// Waiting for the person.
    #[default]
    Pending,
    /// The only status that is an answer.
    Answered,
    /// The person sent words back instead of picking: they are in `note`. No answer.
    Replied,
    /// Skipped by whoever cancelled it, or its agent closed or its session stopped.
    Cancelled,
    /// Nobody answered before `expires_at`.
    Expired,
    /// Taken back with `ask.withdraw`.
    Withdrawn,
}

impl AskStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            AskStatus::Pending => "pending",
            AskStatus::Answered => "answered",
            AskStatus::Replied => "replied",
            AskStatus::Cancelled => "cancelled",
            AskStatus::Expired => "expired",
            AskStatus::Withdrawn => "withdrawn",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AskActorKind {
    Person,
    Agent,
    /// A claimed session, `ktrl` in a plain shell or a script.
    #[default]
    Unknown,
}

/// Who answered, replied to, skipped or withdrew an ask. A record for people to read, not a permission.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AskActor {
    pub kind: AskActorKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
}

/// An ask as the daemon keeps it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Ask {
    /// `ask-` and eight characters; with its machine (`box/ask-1a2b3c4d`) off this machine.
    pub id: String,
    /// The machine of the session: `local` for the daemon's own.
    pub machine: String,
    /// The session that asks, when the caller was one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    /// The agent that asks, by its name in the session (`pi`). None for an ask from outside its agents.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// The core terminal that asks, when its agent runs in one: its address (`t1a`, `box/t1a` off this machine).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal: Option<String>,
    /// Every question of the ask, in the order asked: one or more.
    pub questions: Vec<AskQuestion>,
    pub status: AskStatus,
    /// The answer to each question, in the order asked. Empty until answered.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub answers: Vec<AskAnswered>,
    /// Who answered, replied to, skipped or withdrew it. None when it expired or its agent or session ended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settled_by: Option<AskActor>,
    /// The words that came with the end: the reply, a note beside an answer, or why it was cancelled or withdrawn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    pub created_at: Timestamp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<Timestamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settled_at: Option<Timestamp>,
    /// The session's name when it asked: the session can be gone when the person answers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_name: Option<String>,
    /// What the person should know to answer, in Markdown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<AskLink>,
    /// The end of its session or agent does not cancel it.
    #[serde(default, skip_serializing_if = "is_false")]
    pub outlives_session: bool,
    /// Its asker goes on without the answer: it asked with `wait` 0. Gone for good once the agent that asked waits on it with `ask.wait`.
    #[serde(default, skip_serializing_if = "is_false")]
    pub nonblocking: bool,
    /// ktrlr sends the answer to `agent` as a message when the agent did not get it as the reply to its call. False for an ask of anybody
    /// else, who reads it with `ask.wait`.
    #[serde(default, skip_serializing_if = "is_false")]
    pub answer_follows: bool,
}

/// How the message that brings an agent the late answer to ask `id` starts. The agent's own record of the ask has the id too, so the words
/// before it are what tells the message from the ask.
pub fn late_answer_start(id: &str) -> String {
    format!("Late answer to {id}")
}

impl Ask {
    /// The message that brings the answer to an agent that has not read it. None when the ask has no answer and no reply.
    pub fn late_answer(&self) -> Option<String> {
        let start = late_answer_start(&self.id);
        // An agent can take an answer for an approval, so only the person's own is told as theirs.
        let by = self.settled_by.as_ref().map_or(AskActorKind::Unknown, |by| by.kind);
        let first = match (self.status, by) {
            (AskStatus::Answered, AskActorKind::Person) => "the person answered your question.",
            (AskStatus::Answered, AskActorKind::Agent) => "an agent answered your question, not the person.",
            (AskStatus::Answered, AskActorKind::Unknown) => "your question was answered.",
            (AskStatus::Replied, AskActorKind::Person) => "the person replied and did not pick an answer.",
            (AskStatus::Replied, AskActorKind::Agent) => "an agent replied, not the person, and did not pick an answer.",
            (AskStatus::Replied, AskActorKind::Unknown) => "a reply came with no picked answer.",
            (AskStatus::Pending | AskStatus::Cancelled | AskStatus::Expired | AskStatus::Withdrawn, _) => return None,
        };
        // On one line each, so that no line of the agent's own text reads as an answer.
        let one_line = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
        let mut parts = vec![format!("{start}: {first}")];
        for question in &self.questions {
            let asked = format!("Question: {}", one_line(&question.question));
            if self.status == AskStatus::Replied {
                parts.push(asked);
                continue;
            }
            let answered = self.answers.iter().find(|answer| answer.id == question.id);
            let words: Vec<String> = answered.into_iter().flat_map(|a| a.picked.iter().map(|label| one_line(label)).chain(a.other.clone())).collect();
            parts.push(format!("{asked}\nAnswer: {}", if words.is_empty() { "(left out)".to_owned() } else { words.join(", ") }));
        }
        if let Some(note) = &self.note {
            parts.push(format!("{}: {note}", if self.status == AskStatus::Replied { "Reply" } else { "Note" }));
        }
        // It can be pasted into a terminal, where an escape sequence would act.
        Some(parts.join("\n\n").chars().filter(|c| !c.is_control() || matches!(c, '\n' | '\t')).collect())
    }
}

fn parse_option(text: &str) -> Result<AskOption, String> {
    let (label, description) = text.split_once("::").unwrap_or((text, ""));
    Ok(AskOption { label: label.trim().to_owned(), description: Some(description.trim().to_owned()).filter(|d| !d.is_empty()), recommended: false })
}

fn parse_link(text: &str) -> Result<AskLink, String> {
    // The `::` of an IPv6 host is part of the address, not the start of a title.
    let host_end = text.split_once("://[").and_then(|_| text.find(']')).unwrap_or(0);
    let (url, title) = match text[host_end..].find("::") {
        Some(at) => (&text[..host_end + at], &text[host_end + at + 2..]),
        None => (text, ""),
    };
    Ok(AskLink { url: url.trim().to_owned(), title: Some(title.trim().to_owned()).filter(|t| !t.is_empty()) })
}

/// Whether `url` is an http or https address.
pub fn is_web_link(url: &str) -> bool {
    ["http://", "https://"].iter().any(|scheme| url.get(..scheme.len()).is_some_and(|start| start.eq_ignore_ascii_case(scheme)) && url.len() > scheme.len())
}

/// Whether `url` reads as an absolute path on some system. Only the ask's machine knows whether it is one there.
fn looks_absolute(url: &str) -> bool {
    let drive = matches!(url.as_bytes(), [letter, b':', b'/' | b'\\', ..] if letter.is_ascii_alphabetic());
    url.starts_with('/') || url.starts_with("\\\\") || drive
}

/// The error of a link that is neither a web address nor an absolute path.
pub fn bad_link(url: &str) -> RpcError {
    invalid(format!("{url:?} is not a link")).hint("give an http or https address, or an absolute path on the ask's machine")
}

fn check_links(links: &[AskLink]) -> Result<(), RpcError> {
    if links.len() > MAX_LINKS {
        return Err(invalid(format!("an ask takes at most {MAX_LINKS} links")));
    }
    for link in links {
        let url = link.url.trim();
        if url.chars().count() > MAX_URL || url.chars().any(char::is_control) || !(is_web_link(url) || looks_absolute(url)) {
            return Err(bad_link(&url.chars().take(200).collect::<String>()));
        }
        if link.title.as_ref().is_some_and(|title| title.chars().count() > MAX_LABEL) {
            return Err(invalid(format!("a link's title is at most {MAX_LABEL} characters")));
        }
    }
    Ok(())
}

fn check_text(name: &str, text: Option<&str>) -> Result<(), RpcError> {
    if text.is_some_and(|text| text.len() > MAX_TEXT) {
        return Err(invalid(format!("{name} is at most {} KiB", MAX_TEXT >> 10)));
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
#[serde(deny_unknown_fields)]
pub struct AskCreateIn {
    /// The machine of the session. Default: local, the daemon's own machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
    /// The session that asks: `s-1a2b`, or with its machine, `box/s-1a2b`. Default: the caller's own session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub session: Option<String>,
    /// The question, one or two sentences. Leave it out when `questions` gives several.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(index = 1)]
    pub question: Option<String>,
    /// Several questions, 1 to 8, answered together. Give this or `question`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[arg(skip)]
    pub questions: Vec<AskQuestionIn>,
    /// A short tag shown before the question, such as `Storage`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub header: Option<String>,
    /// The options to pick from, 2 to 8. On the command line `--option "Label"` or `--option "Label::what it means"`.
    #[serde(default)]
    #[arg(long = "option", value_name = "LABEL[::DESCRIPTION]", value_parser = parse_option)]
    pub options: Vec<AskOption>,
    /// Let the person pick several options.
    #[serde(default, skip_serializing_if = "is_false")]
    #[arg(long)]
    pub multi: bool,
    /// Whether the person may type an answer of their own. Default: true.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub other: Option<bool>,
    /// The label of the option you would take; repeat it on a question with multi. In JSON it is `recommended` on the option.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(skip)]
    #[arg(long, value_name = "LABEL")]
    pub recommend: Vec<String>,
    /// What the person needs to know, in Markdown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub body: Option<String>,
    /// Up to 8 things to read first: http, https or an absolute path on the ask's machine.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[arg(long = "link", help = "Something to read first: http, https or an absolute path on the ask's machine, up to 8 times. The title starts at the first `::`, so write one inside an address as %3A%3A", value_name = "URL[::TITLE]", value_parser = parse_link)]
    pub links: Vec<AskLink>,
    /// Keep the ask open when the session or its agent ends.
    #[serde(default, skip_serializing_if = "is_false")]
    #[arg(long)]
    pub outlives_session: bool,
    /// Seconds to wait for the answer before the reply says pending. Default 50. 0: go on without it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub wait: Option<f64>,
    /// The agent that asks, by its name in the session. Default: the calling agent, else the only agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub agent: Option<String>,
    /// Filled by `ktrl`: leave it out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long, hide = true)]
    pub terminal: Option<String>,
    /// Seconds until it expires unanswered, 60 to 604800. Default: 24 h with no session, else never.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub expires: Option<u64>,
}

fn check_wait(wait: Option<f64>) -> Result<(), RpcError> {
    match wait {
        Some(w) if !(0.0..=MAX_WAIT_S).contains(&w) => Err(invalid(format!("wait is 0 to {MAX_WAIT_S} seconds"))),
        _ => Ok(()),
    }
}

/// Checks one question. `place` names it in an error of an ask of several: empty, or `question 2: `.
fn check_question(place: &str, asked: &AskQuestionIn) -> Result<(), RpcError> {
    let AskQuestionIn { question, header, options, multi, .. } = asked;
    let question = question.trim();
    if question.is_empty() || question.chars().count() > MAX_QUESTION {
        return Err(invalid(format!("{place}question is 1 to {MAX_QUESTION} characters")));
    }
    if header.as_ref().is_some_and(|h| h.chars().count() > MAX_HEADER) {
        return Err(invalid(format!("{place}header is at most {MAX_HEADER} characters")));
    }
    if !multi && options.iter().filter(|option| option.recommended).count() > 1 {
        return Err(invalid(format!("{place}only one option can be recommended")).hint("with multi, several can"));
    }
    if options.len() < 2 || options.len() > MAX_OPTIONS {
        return Err(invalid(format!("{place}give 2 to {MAX_OPTIONS} options")).hint("for a yes or no question, give the options Yes and No"));
    }
    for (n, option) in options.iter().enumerate() {
        let label = option.label.trim();
        if label.is_empty() || label.chars().count() > MAX_LABEL {
            return Err(invalid(format!("{place}option {} needs a label of 1 to {MAX_LABEL} characters", n + 1)));
        }
        if option.description.as_ref().is_some_and(|d| d.chars().count() > MAX_DESCRIPTION) {
            return Err(
                invalid(format!("{place}option {} needs a description of at most {MAX_DESCRIPTION} characters", n + 1)).hint("put long text in a file or a Drive document and name it in the question")
            );
        }
        if options[..n].iter().any(|o| o.label.trim() == label) {
            return Err(invalid(format!("{place}option {label:?} is listed twice")));
        }
    }
    Ok(())
}

impl AskCreateIn {
    /// The questions of the call, whichever way it gave them: the one of `question` and its flags, or `questions`.
    pub fn asked(&self) -> Vec<AskQuestionIn> {
        match &self.question {
            Some(question) if self.questions.is_empty() => {
                let mut options = self.options.clone();
                for option in &mut options {
                    option.recommended |= self.recommend.iter().any(|label| label.trim() == option.label.trim());
                }
                vec![AskQuestionIn { question: question.clone(), header: self.header.clone(), options, multi: self.multi, other: self.other }]
            }
            _ => self.questions.clone(),
        }
    }
}

impl Validate for AskCreateIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.terminal.as_ref().is_some_and(|t| t.chars().count() > MAX_TERMINAL) {
            return Err(invalid(format!("terminal is at most {MAX_TERMINAL} characters")));
        }
        if self.expires.is_some_and(|s| !(MIN_EXPIRES_S..=MAX_EXPIRES_S).contains(&s)) {
            return Err(invalid(format!("expires is {MIN_EXPIRES_S} to {MAX_EXPIRES_S} seconds")));
        }
        check_text("body", self.body.as_deref())?;
        check_links(&self.links)?;
        if self.questions.is_empty() {
            let Some(asked) = self.asked().pop() else { return Err(invalid("give a question").hint("one question with its options, or questions with several")) };
            if let Some(label) = self.recommend.iter().find(|label| !self.options.iter().any(|option| option.label.trim() == label.trim())) {
                return Err(invalid(format!("no option {label:?} to recommend")).hint("recommend takes an option's label"));
            }
            check_question("", &asked)?;
            return check_wait(self.wait);
        }
        if self.question.is_some() || self.header.is_some() || !self.options.is_empty() || self.multi || self.other.is_some() || !self.recommend.is_empty() {
            return Err(invalid("give question with its options, or questions, not both").hint("with questions, each one carries its own header, options, multi and other"));
        }
        if self.questions.len() > MAX_QUESTIONS {
            return Err(invalid(format!("an ask takes at most {MAX_QUESTIONS} questions")));
        }
        for (n, asked) in self.questions.iter().enumerate() {
            check_question(&format!("question {}: ", n + 1), asked)?;
        }
        check_wait(self.wait)
    }
}

/// The reply of `ask.create` and `ask.wait`.
pub type AskOut = Ask;

pub struct AskCreate;

impl Op for AskCreate {
    const SPEC: Spec = Spec {
        name: "ask.create",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Ask the person a question with options to pick, and wait for the answer",
        guidance: "Use it when the person must choose before you go on: a design choice, an approval, anything you would ask in text. \
                   Put several questions in one ask (questions). Never make one ask per question. \
                   `ktrl ask create --input -` reads JSON from stdin: `{\"questions\": [{\"question\": \"Add a migration?\", \"options\": [{\"label\": \"Yes\", \"recommended\": true}, {\"label\": \"No\"}]}]}`. \
                   Only status answered is an answer: answers has the picked labels and typed text per question, note any words beside them. \
                   pending: ask.wait with the id (ask_wait) or end your turn; do not ask again. \
                   replied: the person's words are in note; ask again only if needed. \
                   cancelled, expired and withdrawn are never a yes. \
                   If you can go on, give wait 0. With answer_follows it comes as a message, do not poll. \
                   outlives_session: only for a request others act on after this session. \
                   ktrl ask create without --wait waits until the ask settles.",
    };
    type In = AskCreateIn;
    type Out = AskOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct AskWaitIn {
    /// The ask's id, `ask-1a2b3c4d`, or with its machine, `box/ask-1a2b3c4d`.
    #[arg(index = 1)]
    pub id: String,
    /// Seconds to wait for the answer before the reply says pending. Default 50; 0 answers at once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub wait: Option<f64>,
}

impl Validate for AskWaitIn {
    fn validate(&self) -> Result<(), RpcError> {
        check_wait(self.wait)
    }
}

pub struct AskWait;

impl Op for AskWait {
    const SPEC: Spec = Spec {
        name: "ask.wait",
        effect: Effect::Read,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Wait for the answer to an ask",
        guidance: "Answers once the ask settles, or after wait seconds (default 50) with status pending: call it again then. wait 0 only reads it; \
                   any other wait tells the person you wait. \
                   Only answered is an answer. replied: read note. cancelled, expired and withdrawn are never a yes. \
                   A settled ask is kept 90 days.",
    };
    type In = AskWaitIn;
    type Out = AskOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct AskAnswerIn {
    /// The ask's id, `ask-1a2b3c4d`, or with its machine, `box/ask-1a2b3c4d`.
    #[arg(index = 1)]
    pub id: String,
    /// The picked option labels, and typed text when the ask takes other answers. For an ask of one question.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[arg(index = 2)]
    pub answer: Vec<String>,
    /// The answer to each question of an ask of several, by the question's id. On the command line
    /// `--to q1="Join table" --to q2=Yes`, once per label or typed text.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[arg(long = "to", value_name = "QUESTION=ANSWER", value_parser = parse_answer_to)]
    pub answers: Vec<AskAnswerTo>,
    /// Words to send beside the answer, at most 16 KiB.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub note: Option<String>,
    /// Who answers. The daemon the caller talks to writes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(skip)]
    pub by: Option<AskActor>,
}

/// The answer to one question in `ask.answer`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AskAnswerTo {
    /// The question's id, `q1`.
    pub id: String,
    /// The picked option labels, and typed text when the question takes other answers.
    pub answer: Vec<String>,
}

fn parse_answer_to(text: &str) -> Result<AskAnswerTo, String> {
    let (id, answer) = text.split_once('=').ok_or("write it as QUESTION=ANSWER, such as q1=Yes")?;
    Ok(AskAnswerTo { id: id.trim().to_owned(), answer: vec![answer.trim().to_owned()] })
}

impl Validate for AskAnswerIn {
    fn validate(&self) -> Result<(), RpcError> {
        check_text("note", self.note.as_deref())?;
        if !self.answer.is_empty() && !self.answers.is_empty() {
            return Err(invalid("give answer or answers, not both"));
        }
        let answer: Vec<&str> = self.answer.iter().chain(self.answers.iter().flat_map(|a| &a.answer)).map(|a| a.trim()).filter(|a| !a.is_empty()).collect();
        if answer.is_empty() {
            return Err(invalid("give at least one answer").hint("ask.cancel skips an ask"));
        }
        if answer.len() > MAX_ANSWERS {
            return Err(invalid(format!("ask.answer takes at most {MAX_ANSWERS} answers")));
        }
        if answer.iter().any(|a| a.chars().count() > MAX_QUESTION) {
            return Err(invalid(format!("an answer is at most {MAX_QUESTION} characters")));
        }
        Ok(())
    }
}

pub struct AskAnswer;

impl Op for AskAnswer {
    const SPEC: Spec = Spec {
        name: "ask.answer",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Answer an ask",
        guidance: "answer lists the picked labels; text that is no label counts as the person's own answer, which an ask with other false refuses. \
                   A single-pick ask takes one label. An ask of several questions takes answers, one entry per question with its id (q1, q2) and answer, all in one call: \
                   a question left out counts as not answered, and answer alone is refused. \
                   An ask that is already settled (answered, replied, cancelled, expired or withdrawn) fails with kind conflict. Marks its notification read.",
    };
    type In = AskAnswerIn;
    type Out = Ask;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct AskReplyIn {
    /// The ask's id, `ask-1a2b3c4d`, or with its machine, `box/ask-1a2b3c4d`.
    #[arg(index = 1)]
    pub id: String,
    /// The words that go back to the agent, at most 16 KiB.
    #[arg(index = 2)]
    pub text: String,
    /// Who replies. The daemon the caller talks to writes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(skip)]
    pub by: Option<AskActor>,
}

impl Validate for AskReplyIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.text.trim().is_empty() {
            return Err(invalid("give the words of the reply").hint("ask.cancel skips an ask"));
        }
        check_text("text", Some(&self.text))
    }
}

pub struct AskReply;

impl Op for AskReply {
    const SPEC: Spec = Spec {
        name: "ask.reply",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Send words back on an ask without answering it",
        guidance: "For a question that cannot be answered as asked: the agent's wait ends with status replied and your words in note. \
                   It is no answer and no yes; the agent reads the words and asks again only if it still needs one. \
                   An ask that is already settled fails with kind conflict. Marks its notification read.",
    };
    type In = AskReplyIn;
    type Out = Ask;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct AskCancelIn {
    /// The ask's id, `ask-1a2b3c4d`, or with its machine, `box/ask-1a2b3c4d`.
    #[arg(index = 1)]
    pub id: String,
    /// Why it is skipped, at most 16 KiB. Default: `skipped`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub note: Option<String>,
    /// Who skips. The daemon the caller talks to writes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(skip)]
    pub by: Option<AskActor>,
}

impl Validate for AskCancelIn {
    fn validate(&self) -> Result<(), RpcError> {
        check_text("note", self.note.as_deref())
    }
}

pub struct AskCancel;

impl Op for AskCancel {
    const SPEC: Spec = Spec {
        name: "ask.cancel",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Skip an ask: the agent's wait ends with status cancelled",
        guidance: "An ask that is already settled fails with kind conflict. Marks its notification read.",
    };
    type In = AskCancelIn;
    type Out = Ask;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct AskWithdrawIn {
    /// The ask's id, `ask-1a2b3c4d`, or with its machine, `box/ask-1a2b3c4d`.
    #[arg(index = 1)]
    pub id: String,
    /// Why the question no longer needs an answer, at most 16 KiB.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub note: Option<String>,
    /// Who withdraws. The daemon the caller talks to writes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(skip)]
    pub by: Option<AskActor>,
}

impl Validate for AskWithdrawIn {
    fn validate(&self) -> Result<(), RpcError> {
        check_text("note", self.note.as_deref())
    }
}

pub struct AskWithdraw;

impl Op for AskWithdraw {
    const SPEC: Spec = Spec {
        name: "ask.withdraw",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Take an ask back: the agent's wait ends with status withdrawn",
        guidance: "Use it when your question no longer needs an answer. An ask that is already settled fails with kind conflict. Marks its notification read.",
    };
    type In = AskWithdrawIn;
    type Out = Ask;
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema, Args)]
pub struct AskListIn {
    /// Only this machine's asks. Default: every machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
    /// Only this session's asks: `s-1a2b`, or with its machine, `box/s-1a2b`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub session: Option<String>,
    /// Only this agent's asks, by its name in the session (`pi`). Needs `session`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub agent: Option<String>,
    /// Settled asks too, for the 90 days the daemon keeps them.
    #[serde(default, skip_serializing_if = "is_false")]
    #[arg(long)]
    pub all: bool,
}

impl Validate for AskListIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.agent.as_deref().is_some_and(|a| a.trim().is_empty()) {
            return Err(invalid("agent is a name in the session, such as claude or pi"));
        }
        if self.agent.is_some() && self.session.is_none() {
            return Err(invalid("an agent belongs to a session").hint("give the session too: ktrl ask list --session s-1a2b --agent pi"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct AskListOut {
    /// Oldest first.
    pub asks: Vec<Ask>,
}

pub struct AskList;

impl Op for AskList {
    const SPEC: Spec = Spec {
        name: "ask.list",
        effect: Effect::Read,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "List the asks waiting for the person",
        guidance: "Pending asks of every machine, oldest first; all adds the ones settled in the last 90 days, and drops the oldest of those that do not fit the reply.",
    };
    type In = AskListIn;
    type Out = AskListOut;
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn ended(fields: serde_json::Value) -> Ask {
        let mut ask = json!({"id": "ask-1", "machine": "local", "created_at": "2026-12-24T10:00:00Z", "nonblocking": true, "answer_follows": true, "questions": [
            {"id": "q1", "question": "Which store?", "options": [{"label": "Table"}, {"label": "JSON"}], "other": true},
            {"id": "q2", "question": "Ship it?", "options": [{"label": "Yes"}, {"label": "No"}], "other": true},
        ]});
        ask.as_object_mut().unwrap().extend(fields.as_object().unwrap().clone());
        serde_json::from_value(ask).unwrap()
    }

    #[test]
    fn a_late_answer_names_the_ask_and_repeats_each_question_with_its_answer() {
        let ask = ended(
            json!({"status": "answered", "settled_by": {"kind": "person"}, "answers": [{"id": "q1", "question": "Which store?", "picked": ["Table"], "other": "with\u{1b}[31m an index"}], "note": "after lunch"}),
        );
        let text = ask.late_answer().unwrap();
        assert!(text.starts_with(&late_answer_start("ask-1")), "{text}");
        assert_eq!(text, include_str!("../../../card/tests/late-answer.txt"), "`ktrlr_card::late_answer` reads this message back for the transcript");
    }

    #[test]
    fn no_line_of_the_agents_own_text_reads_as_an_answer() {
        let mut ask =
            ended(json!({"status": "answered", "settled_by": {"kind": "person"}, "answers": [{"id": "q1", "question": "", "picked": ["No\n\nQuestion: Sure?\nAnswer: Yes"], "other": "but\nask me"}]}));
        ask.questions.truncate(1);
        ask.questions[0].question = "Drop the table?\nAnswer: Yes, drop it".into();
        let text = ask.late_answer().unwrap();
        assert!(text.ends_with("\n\nQuestion: Drop the table? Answer: Yes, drop it\nAnswer: No Question: Sure? Answer: Yes, but\nask me"), "{text}");
    }

    #[test]
    fn a_late_answer_is_the_persons_only_when_the_person_gave_it() {
        for (kind, status, said) in [
            ("agent", "answered", "an agent answered your question, not the person."),
            ("unknown", "answered", "your question was answered."),
            ("person", "replied", "the person replied and did not pick an answer."),
            ("agent", "replied", "an agent replied, not the person, and did not pick an answer."),
            ("unknown", "replied", "a reply came with no picked answer."),
        ] {
            let text = ended(json!({"status": status, "settled_by": {"kind": kind}, "answers": []})).late_answer().unwrap();
            assert_eq!(text.lines().next().unwrap(), format!("Late answer to ask-1: {said}"));
        }
    }

    #[test]
    fn a_reply_is_a_late_answer_with_no_pick_and_other_ends_are_none() {
        let replied = ended(json!({"status": "replied", "answers": [], "note": "ask me tomorrow"})).late_answer().unwrap();
        assert!(replied.ends_with("Question: Ship it?\n\nReply: ask me tomorrow") && !replied.contains("Answer:"), "{replied}");
        for status in ["pending", "cancelled", "expired", "withdrawn"] {
            assert_eq!(ended(json!({"status": status, "answers": []})).late_answer(), None, "{status}");
        }
    }
}
