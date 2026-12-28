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
}

/// One question of an ask, as `ask.create` takes it in `questions`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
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

/// Who answered, skipped or withdrew an ask. A record for people to read, not a permission.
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
    /// Who answered, skipped or withdrew it. None when it expired or its agent or session ended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settled_by: Option<AskActor>,
    /// Why it was cancelled or withdrawn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    pub created_at: Timestamp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<Timestamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settled_at: Option<Timestamp>,
}

fn parse_option(text: &str) -> Result<AskOption, String> {
    Ok(match text.split_once("::") {
        Some((label, description)) => AskOption { label: label.trim().to_owned(), description: Some(description.trim().to_owned()).filter(|d| !d.is_empty()) },
        None => AskOption { label: text.trim().to_owned(), description: None },
    })
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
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
    /// Several questions in one ask, 1 to 8, each with its own header, options, multi and other. The person steps
    /// through them on one card and answers all at once. Give this or `question`, not both. `ktrl ask create --input`
    /// reads them as JSON.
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
    /// Seconds to wait for the answer before the reply says pending. Default 50; 0 answers at once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub wait: Option<f64>,
    /// The agent that asks, by its name in the session. Default: the calling agent, else the only agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub agent: Option<String>,
    /// The terminal that asks, by its address. Kept only for an ask of the caller's own session. `ktrl` fills it from
    /// `HC_TERMINAL_ID`, so an agent never gives it.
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
fn check_question(place: &str, question: &str, header: Option<&str>, options: &[AskOption]) -> Result<(), RpcError> {
    let question = question.trim();
    if question.is_empty() || question.chars().count() > MAX_QUESTION {
        return Err(invalid(format!("{place}question is 1 to {MAX_QUESTION} characters")));
    }
    if header.is_some_and(|h| h.chars().count() > MAX_HEADER) {
        return Err(invalid(format!("{place}header is at most {MAX_HEADER} characters")));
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
                vec![AskQuestionIn { question: question.clone(), header: self.header.clone(), options: self.options.clone(), multi: self.multi, other: self.other }]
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
        if self.questions.is_empty() {
            let Some(question) = &self.question else { return Err(invalid("give a question").hint("one question with its options, or questions with several")) };
            check_question("", question, self.header.as_deref(), &self.options)?;
            return check_wait(self.wait);
        }
        if self.question.is_some() || self.header.is_some() || !self.options.is_empty() || self.multi || self.other.is_some() {
            return Err(invalid("give question with its options, or questions, not both").hint("with questions, each one carries its own header, options, multi and other"));
        }
        if self.questions.len() > MAX_QUESTIONS {
            return Err(invalid(format!("an ask takes at most {MAX_QUESTIONS} questions")));
        }
        for (n, q) in self.questions.iter().enumerate() {
            check_question(&format!("question {}: ", n + 1), &q.question, q.header.as_deref(), &q.options)?;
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
        guidance: "Use it when the person must choose before you go on: a design choice, an approval (Yes and No), anything you would stop and ask in text. \
                   When you have several questions, put them all in one ask: questions takes 1 to 8, each with its question, header, 2 to 8 options, multi and other, \
                   answered together on one card. Never make one ask per question: they pile up. \
                   On the command line, `ktrl ask create --input -` reads the JSON from stdin: `{\"questions\": [{\"question\": \"How should tags be stored?\", \"header\": \"Storage\", \"options\": [{\"label\": \"Join table\", \"description\": \"easy to filter\"}, {\"label\": \"JSON column\"}]}, {\"question\": \"Add a migration?\", \"options\": [{\"label\": \"Yes\"}, {\"label\": \"No\"}]}]}`. \
                   The reply holds up to wait seconds (default 50) for the answer. Status answered: answers has one entry per question, in order, with the picked labels and other, the typed text; \
                   a skipped question has neither. \
                   Status pending: no answer yet; call ask.wait with the id (ask_wait) and do not ask again. \
                   Only answered is an answer: cancelled, expired and withdrawn are never a yes, so go on without it or ask in text. \
                   ktrl ask create keeps waiting by itself until the ask settles.",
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
        guidance: "Answers the ask once it settles, or after wait seconds (default 50) with status pending: call it again then. \
                   Only status answered is an answer: cancelled, expired and withdrawn are never a yes. \
                   A settled ask is kept an hour, then it is kind not_found.",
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
                   An ask that is already settled (answered, cancelled, expired or withdrawn) fails with kind conflict. Marks its notification read.",
    };
    type In = AskAnswerIn;
    type Out = Ask;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct AskCancelIn {
    /// The ask's id, `ask-1a2b3c4d`, or with its machine, `box/ask-1a2b3c4d`.
    #[arg(index = 1)]
    pub id: String,
    /// Who skips. The daemon the caller talks to writes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(skip)]
    pub by: Option<AskActor>,
}

impl Validate for AskCancelIn {}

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
    /// Why the question no longer needs an answer.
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
        if self.note.as_ref().is_some_and(|note| note.chars().count() > MAX_QUESTION) {
            return Err(invalid(format!("note is at most {MAX_QUESTION} characters")));
        }
        Ok(())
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
    /// Settled asks too, for the hour the daemon keeps them.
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
        guidance: "Pending asks of every machine, oldest first; all adds the ones settled in the last hour, and drops the oldest of those that do not fit the reply.",
    };
    type In = AskListIn;
    type Out = AskListOut;
}
