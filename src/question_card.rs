//! The one question card (Hayden, t-78n6n09z): every source that asks the person converts its questions to
//! [`Question`]s, and [`QuestionCard`] draws them as one list (t-aoxmeqhk) wherever they show, in the conversation's
//! transcript and in the strip over an agent's terminal. The sources today are an agent's own question tool (claude's
//! AskUserQuestion, codex's request_user_input, and the neutral `ask_person` tool that the ACP and pi adapters make for
//! elicitation and extension dialogs; [`from_agent_tool`]) and a `ktrl ask` record ([`from_ask_record`]).
//! The card only says what the person chose ([`QuestionCardEvent`]); its owner sends that to the source's op.
//! Only an ask ([`QuestionCard::ask`]) has a body, links, a note and Reply: an agent's own question tool cannot take them.

use std::collections::{BTreeMap, HashMap};

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_base::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use serde_json::Value;

use crate::settings::{color as c, z};
use crate::ui::{self, Button, ButtonKind, Icon, tokens};

/// The card's spaces (t-aoxmeqhk).
mod space {
    /// Between small items of one line.
    pub const TIGHT: f32 = 4.0;
    /// Between the footer's items.
    pub const ROW: f32 = 8.0;
    /// Between a row's mark and its words, and above and below the words.
    pub const OPTION: f32 = 9.0;
    /// Between the card's parts.
    pub const PART: f32 = 12.0;
    /// From the rim to the words. The lines between the answers run from rim to rim.
    pub const EDGE: f32 = 16.0;
}

/// The circle or square before an answer.
const MARK: f32 = 16.0;
/// The number at the end of a row, so the digits of every row are in one column.
const NUMBER: f32 = 12.0;

/// Over a terminal a long body scrolls in its own box, so the card does not cover the screen.
const BODY_CAP: f32 = 160.0;
/// The longest words on a link button, in characters.
const LINK_WORDS: usize = 40;

/// `ktrlr_ops::agent::conversation::QUESTION_TOOL`: the app does not link ktrlr-ops, so the name is repeated here.
const ASK_PERSON: &str = "ask_person";

/// One question, as every source puts it.
#[derive(Clone, Debug, PartialEq)]
pub struct Question {
    /// What the answer is keyed by: codex's `id`, claude's question text, an ask record's question id.
    pub id: String,
    pub header: String,
    pub question: String,
    pub options: Vec<QuestionOption>,
    pub multi: bool,
    /// Whether a typed answer is allowed.
    pub other: bool,
    /// The text to edit, for a question that takes several lines (pi's editor dialog). The answer is the whole text as it stands, also an empty one.
    pub long: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct QuestionOption {
    /// What the answer sends back, as it came.
    pub label: String,
    pub description: String,
    pub recommended: bool,
    /// An agent's question tool has no flag for the answer it would pick, only a mark at the label's end.
    marked: bool,
}

const RECOMMENDED_MARK: &str = " (Recommended)";

impl QuestionOption {
    fn words(&self) -> &str {
        self.label.strip_suffix(RECOMMENDED_MARK).filter(|_| self.marked).unwrap_or(&self.label)
    }
}

fn text(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_owned()
}

fn options_of(question: &Value, from_ask: bool) -> Vec<QuestionOption> {
    let option = |o: &Value| {
        let label = text(&o["label"]);
        let marked = !from_ask && label.ends_with(RECOMMENDED_MARK);
        QuestionOption { description: text(&o["description"]), recommended: marked || (from_ask && o["recommended"] == true), marked, label }
    };
    question["options"].as_array().into_iter().flatten().map(option).collect()
}

/// The questions of an agent's question tool: claude's AskUserQuestion (always takes typed text) or codex's
/// request_user_input (`isOther`), or the neutral tool of the adapters, which has codex's shape. Any other tool has none.
pub fn from_agent_tool(tool: &Value) -> Vec<Question> {
    let codex = tool["name"] == "request_user_input" || tool["name"] == ASK_PERSON;
    if !(codex || tool["name"] == "AskUserQuestion") {
        return Vec::new();
    }
    tool["input"]["questions"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|q| Question {
            id: if codex { text(&q["id"]) } else { text(&q["question"]) },
            header: text(&q["header"]),
            question: text(&q["question"]),
            options: options_of(q, false),
            multi: q["multiSelect"] == true,
            other: !codex || q["isOther"] == true,
            long: (q["multiline"] == true).then(|| text(&q["prefill"])),
        })
        .collect()
}

/// The questions of a `ktrl ask` record (`ask.create`), keyed by their ids (`q1`, `q2`). A question takes typed text
/// unless it says `other: false`.
pub fn from_ask_record(ask: &Value) -> Vec<Question> {
    let question = |id: String, q: &Value| Question {
        id,
        header: text(&q["header"]),
        question: text(&q["question"]),
        options: options_of(q, true),
        multi: q["multi"] == true,
        other: q["other"] != false,
        long: None,
    };
    ask["questions"].as_array().into_iter().flatten().map(|q| question(text(&q["id"]), q)).collect()
}

/// What the person chose, by question id. Picks and typed text stay apart, because the sources take them differently.
#[derive(Debug, Default, PartialEq)]
pub struct Answers {
    pub picked: BTreeMap<String, Vec<String>>,
    pub typed: BTreeMap<String, String>,
    /// Words beside the answer. Only an ask takes them.
    pub note: Option<String>,
}

/// What an ask holds beyond its questions.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AskContext {
    /// The machine of the ask: its links and paths are that machine's.
    pub machine: String,
    /// Markdown.
    pub body: Option<String>,
    pub links: Vec<Link>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Link {
    pub url: String,
    pub title: Option<String>,
}

impl Link {
    fn words(&self) -> String {
        let words = self.title.clone().filter(|title| !title.is_empty()).unwrap_or_else(|| {
            let address = self.url.split_once("://").map_or(self.url.as_str(), |(_, rest)| rest);
            address.strip_prefix("www.").unwrap_or(address).trim_end_matches('/').to_owned()
        });
        crate::conversation_attachments::short_name(&words, LINK_WORDS)
    }

    /// What `links::open_url_from` takes: a web address as it is, and a path on `machine` as the app's own file link.
    fn target(&self, machine: &str) -> String {
        let windows = self.url.starts_with("\\\\") || self.url.as_bytes().get(1) == Some(&b':');
        if !(windows || self.url.starts_with('/')) {
            return self.url.clone();
        }
        let path = if windows { self.url.replace('\\', "/") } else { self.url.clone() };
        let machine = if machine.is_empty() { crate::daemon::LOCAL_MACHINE } else { machine };
        // Not through `Url`, which drops `..`: on a path through a symlink that names another file.
        format!("ktrlr://file/{}/{}", crate::editor::encode_path(machine), crate::editor::encode_path(path.trim_start_matches('/')))
    }
}

impl AskContext {
    pub fn from_record(ask: &Value) -> AskContext {
        let link = |l: &Value| Link { url: text(&l["url"]), title: l["title"].as_str().map(str::to_owned) };
        AskContext {
            machine: text(&ask["machine"]),
            body: ask["body"].as_str().filter(|body| !body.trim().is_empty()).map(str::to_owned),
            links: ask["links"].as_array().into_iter().flatten().map(link).collect(),
        }
    }
}

impl Answers {
    /// The picks of each question, then its typed text as one more answer.
    pub fn merged(&self) -> BTreeMap<String, Vec<String>> {
        let mut merged = self.picked.clone();
        for (question, text) in &self.typed {
            merged.entry(question.clone()).or_default().push(text.clone());
        }
        merged
    }
}

pub enum QuestionCardEvent {
    /// Answer on the last question. The card keeps its state: the owner drops it once the source took the answer.
    Answered(Answers),
    /// Words back in place of an answer. Only an ask sends it.
    Replied(String),
    /// Decline: answer none of the questions, with the words of an open note.
    Declined(Option<String>),
    /// The card changed size, so a list that holds it measures it again.
    Resized,
    /// The person steps to the ask after this one, or before it.
    Turned { forward: bool },
}

/// Where the card sits. In the transcript the person's keys reach it and its footer shows them; over a terminal the
/// terminal keeps the keys, and the card needs a fill the screen cannot show through. `List` is a card in a list of
/// asks whose owner passes keys only to the card with the focus: it looks as in the transcript, and N and R work too,
/// which in the transcript start a message. `OverChat` floats over the transcript, and its owner passes keys only while it is armed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Place {
    Transcript,
    OverTerminal,
    List,
    OverChat,
}

impl Place {
    fn floats(self) -> bool {
        matches!(self, Place::OverTerminal | Place::OverChat)
    }

    /// Whether the card has the keys only while its owner arms it.
    fn is_armed_by_owner(self) -> bool {
        matches!(self, Place::List | Place::OverChat)
    }
}

/// The field for a typed answer.
#[derive(Clone)]
enum Field {
    Line(Entity<InputState>),
    Lines(Entity<TextareaState>),
}

impl Field {
    fn value(&self, cx: &App) -> String {
        match self {
            Field::Line(field) => field.read(cx).value().trim().to_owned(),
            Field::Lines(field) => field.read(cx).value().to_string(),
        }
    }

    fn set(&self, text: &str, window: &mut Window, cx: &mut App) {
        match self {
            Field::Line(field) => field.update(cx, |field, cx| field.set_value(text.to_owned(), window, cx)),
            Field::Lines(field) => field.update(cx, |field, cx| field.set_value(text.to_owned(), window, cx)),
        }
    }

    fn focus(&self, window: &mut Window, cx: &mut App) {
        match self {
            Field::Line(field) => field.update(cx, |field, cx| field.focus(window, cx)),
            Field::Lines(field) => field.update(cx, |field, cx| field.focus(window, cx)),
        }
    }

    fn element(&self) -> AnyElement {
        match self {
            Field::Line(field) => Input::new(field).into_any_element(),
            Field::Lines(field) => Textarea::new(field).into_any_element(),
        }
    }
}

pub struct QuestionCard {
    /// Names the card's parts for tests and `do` calls: `question-card-<key>`.
    key: String,
    questions: Vec<Question>,
    place: Place,
    step: usize,
    picked: HashMap<String, Vec<String>>,
    others: HashMap<String, Field>,
    /// How many other asks wait behind this one, where only one shows.
    more: usize,
    /// The place of this ask among the ones its owner steps through, from 0, and how many there are.
    turn: Option<(usize, usize)>,
    error: Option<String>,
    ask: Option<AskContext>,
    note: Option<Entity<InputState>>,
    note_open: bool,
    reply: Option<Entity<InputState>>,
    /// The note stays open underneath, so leaving Reply shows it again.
    replying: bool,
    /// Where the keyboard goes back to when the note or reply field closes.
    return_focus: Option<FocusHandle>,
    /// Whether the owner's keys reach this card, where the owner says so (`Place::is_armed_by_owner`): only then does it show them.
    armed: bool,
    /// A call for this ask is on its way, so the card takes no second answer.
    sending: bool,
    /// Why the person may not type an answer here (a guest: typed words need the host). The Other row then shows faded with this reason, so
    /// the person learns it before a pick, not from a refusal after.
    no_own_words: Option<String>,
}

impl EventEmitter<QuestionCardEvent> for QuestionCard {}

impl QuestionCard {
    pub fn new(key: impl Into<String>, questions: Vec<Question>, place: Place) -> Self {
        QuestionCard {
            key: key.into(),
            questions,
            place,
            step: 0,
            picked: HashMap::new(),
            others: HashMap::new(),
            more: 0,
            turn: None,
            error: None,
            ask: None,
            note: None,
            note_open: false,
            reply: None,
            replying: false,
            return_focus: None,
            armed: true,
            sending: false,
            no_own_words: None,
        }
    }

    pub fn without_own_words(mut self, why: impl Into<String>) -> Self {
        self.no_own_words = Some(why.into());
        self
    }

    #[cfg(test)]
    pub fn armed(&self) -> bool {
        self.armed
    }

    pub fn set_armed(&mut self, armed: bool, cx: &mut Context<Self>) {
        if self.armed != armed {
            self.armed = armed;
            cx.notify();
        }
    }

    pub fn set_sending(&mut self, sending: bool, cx: &mut Context<Self>) {
        if self.sending != sending {
            self.sending = sending;
            cx.notify();
        }
    }

    /// Whether one of the card's text fields has the keyboard.
    pub fn field_focused(&self, window: &Window, cx: &App) -> bool {
        let words = [&self.note, &self.reply].into_iter().flatten().any(|f| f.read(cx).focus_handle(cx).is_focused(window));
        words || self.answer_field_focused(window, cx)
    }

    /// Whether the field for the answer in the person's own words has the keyboard. Esc closes the note's and the reply's by itself.
    pub fn answer_field_focused(&self, window: &Window, cx: &App) -> bool {
        self.others.values().any(|field| match field {
            Field::Line(f) => f.read(cx).focus_handle(cx).is_focused(window),
            Field::Lines(f) => f.read(cx).focus_handle(cx).is_focused(window),
        })
    }

    /// The card of a `ktrl ask`: it shows the ask's body and links, and offers a note and Reply.
    pub fn ask(mut self, context: AskContext) -> Self {
        self.ask = Some(context);
        self
    }

    fn open_note(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_replying(false, cx);
        self.note_open = true;
        let field = match &self.note {
            Some(field) => field.clone(),
            None => self.words_field("A note beside your answer", window, cx),
        };
        self.note = Some(field.clone());
        self.take_focus(&field, window, cx);
    }

    fn open_reply(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let field = match &self.reply {
            Some(field) => field.clone(),
            None => self.words_field("Reply without answering", window, cx),
        };
        self.reply = Some(field.clone());
        self.set_replying(true, cx);
        self.take_focus(&field, window, cx);
    }

    fn toggle_note(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.note_open && !self.replying {
            self.note_open = false;
            self.give_focus_back(window, cx);
        } else {
            self.open_note(window, cx);
        }
    }

    fn toggle_reply(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.replying {
            self.set_replying(false, cx);
            self.give_focus_back(window, cx);
        } else {
            self.open_reply(window, cx);
        }
    }

    fn set_replying(&mut self, replying: bool, cx: &mut Context<Self>) {
        self.replying = replying;
        for field in self.others.values() {
            if let Field::Line(field) = field {
                field.update(cx, |field, cx| field.set_disabled(replying, cx));
            }
        }
    }

    fn words_field(&mut self, placeholder: &'static str, window: &mut Window, cx: &mut Context<Self>) -> Entity<InputState> {
        let field = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        cx.subscribe(&field, |this, _, event: &InputEvent, cx| match event {
            InputEvent::PressEnter { .. } => this.primary(cx),
            InputEvent::Change => cx.notify(),
            _ => {}
        })
        .detach();
        field
    }

    fn take_focus(&mut self, field: &Entity<InputState>, window: &mut Window, cx: &mut Context<Self>) {
        let ours = [&self.note, &self.reply].into_iter().flatten().any(|f| f.read(cx).focus_handle(cx).is_focused(window));
        if !ours {
            self.return_focus = window.focused(cx);
        }
        field.update(cx, |field, cx| field.focus(window, cx));
        self.changed(cx);
    }

    fn give_focus_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(handle) = self.return_focus.take() {
            window.focus(&handle, cx);
        }
        self.changed(cx);
    }

    /// The words of the open field.
    fn words_of(field: Option<&Entity<InputState>>, cx: &App) -> String {
        field.map(|field| field.read(cx).value().trim().to_owned()).unwrap_or_default()
    }

    /// Only a note the person sees goes along: a closed one, or one under Reply, does not.
    fn open_note_words(&self, cx: &App) -> Option<String> {
        let shown = self.note.as_ref().filter(|_| self.note_open && !self.replying);
        Some(Self::words_of(shown, cx)).filter(|note| !note.is_empty())
    }

    /// What the filled-in card does on Enter in a field and on its last button.
    fn primary(&mut self, cx: &mut Context<Self>) {
        if self.sending {
            return;
        }
        if !self.replying {
            return self.advance(cx);
        }
        let words = Self::words_of(self.reply.as_ref(), cx);
        if !words.is_empty() {
            cx.emit(QuestionCardEvent::Replied(words));
        }
    }

    pub fn set_more(&mut self, more: usize, cx: &mut Context<Self>) {
        if self.more != more {
            self.more = more;
            self.changed(cx);
        }
    }

    /// The ask's place among the ones the person can step through, None for one that stands alone.
    pub fn set_turn(&mut self, turn: Option<(usize, usize)>, cx: &mut Context<Self>) {
        if self.turn != turn {
            self.turn = turn;
            self.changed(cx);
        }
    }

    /// The source refused the answer: the card says why and keeps the person's picks.
    pub fn set_error(&mut self, error: Option<String>, cx: &mut Context<Self>) {
        if self.error != error {
            self.error = error;
            self.changed(cx);
        }
    }

    fn changed(&mut self, cx: &mut Context<Self>) {
        cx.emit(QuestionCardEvent::Resized);
        cx.notify();
    }

    fn step(&self) -> usize {
        self.step.min(self.questions.len().saturating_sub(1))
    }

    fn shown(&self) -> Option<&Question> {
        self.questions.get(self.step())
    }

    fn pick(&mut self, question: &str, label: &str, multi: bool, cx: &mut Context<Self>) {
        let picked = self.picked.entry(question.to_owned()).or_default();
        let had = picked.iter().any(|l| l == label);
        if !multi {
            picked.clear();
        }
        if had {
            picked.retain(|l| l != label);
        } else {
            picked.push(label.to_owned());
        }
        self.changed(cx);
    }

    fn other_field(&mut self, question: &str, window: &mut Window, cx: &mut Context<Self>) -> Field {
        if let Some(field) = self.others.get(question) {
            return field.clone();
        }
        let long = self.questions.iter().find(|q| q.id == question).and_then(|q| q.long.clone());
        let field = if let Some(prefill) = long {
            // Enter answers and Shift+Enter breaks the line, as in the composer.
            let field = cx.new(|cx| {
                let mut field = TextareaState::new(window, cx).auto_grow(3, 12).submit_on_enter(true);
                let end = prefill.len();
                field.set_value(prefill, window, cx);
                field.set_selected_range(end..end, cx);
                field
            });
            cx.subscribe(&field, |this, _, event: &InputEvent, cx| match event {
                InputEvent::PressEnter { shift: false, .. } => this.primary(cx),
                InputEvent::Change => this.changed(cx),
                _ => {}
            })
            .detach();
            Field::Lines(field)
        } else {
            let field = cx.new(|cx| InputState::new(window, cx).placeholder("Answer in your own words"));
            cx.subscribe(&field, |this, _, event: &InputEvent, cx| match event {
                InputEvent::PressEnter { .. } => this.primary(cx),
                // Typed text marks the Other row picked.
                InputEvent::Change => cx.notify(),
                _ => {}
            })
            .detach();
            Field::Line(field)
        };
        self.others.insert(question.to_owned(), field.clone());
        field
    }

    /// Next on a question before the last, Answer on the last: every answer goes in one [`QuestionCardEvent::Answered`].
    fn advance(&mut self, cx: &mut Context<Self>) {
        if self.step() + 1 < self.questions.len() {
            self.step = self.step() + 1;
            self.changed(cx);
        } else {
            let answers = self.answers(cx);
            cx.emit(QuestionCardEvent::Answered(answers));
        }
    }

    fn step_back(&mut self, cx: &mut Context<Self>) -> bool {
        if self.step() == 0 || self.replying {
            return false;
        }
        self.step = self.step() - 1;
        self.changed(cx);
        true
    }

    /// Leaves the shown question unanswered and goes on: its picks and typed text go, so its id is left out of the
    /// answers, and on the last question the rest are sent. Only a card of several questions has it.
    fn skip_question(&mut self, cx: &mut Context<Self>) -> bool {
        if self.questions.len() < 2 || self.replying {
            return false;
        }
        let Some(question) = self.shown().map(|q| q.id.clone()) else { return false };
        self.picked.remove(&question);
        self.others.remove(&question);
        self.advance(cx);
        true
    }

    fn decline(&mut self, cx: &mut Context<Self>) {
        if self.sending {
            return;
        }
        let note = self.open_note_words(cx);
        cx.emit(QuestionCardEvent::Declined(note));
    }

    /// Every question's picks and typed text so far.
    pub fn answers(&self, cx: &App) -> Answers {
        let picked = self.picked.iter().filter(|(_, labels)| !labels.is_empty()).map(|(q, labels)| (q.clone(), labels.clone())).collect();
        let mut typed: BTreeMap<String, String> = self.others.iter().map(|(q, field)| (q.clone(), field.value(cx))).filter(|(_, t)| !t.is_empty()).collect();
        // Text to edit answers as it stands: unchanged, or emptied.
        for (id, prefill) in self.questions.iter().filter_map(|q| Some((&q.id, q.long.as_ref()?))) {
            typed.insert(id.clone(), self.others.get(id).map_or_else(|| prefill.clone(), |field| field.value(cx)));
        }
        let note = self.open_note_words(cx);
        Answers { picked, typed, note }
    }

    /// Puts `text` in the shown question's Other field, as `conversation.question` does with `other`.
    pub fn type_other(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) -> Result<(), String> {
        if self.replying {
            return Err("this card is writing a reply".to_owned());
        }
        if let Some(why) = &self.no_own_words {
            return Err(why.clone());
        }
        let Some(question) = self.shown().filter(|q| q.other).map(|q| q.id.clone()) else { return Err("this question takes no typed answer".to_owned()) };
        self.other_field(&question, window, cx).set(text, window, cx);
        self.changed(cx);
        Ok(())
    }

    /// The card's keys while the conversation's composer is empty: a number picks that option of the shown question
    /// (the number after the last option goes to the Other field), Enter goes to the next question or answers on the
    /// last, Shift+Tab goes back a question, and S skips the shown question of a card of several. In `Place::List`, N
    /// opens an ask's note and R its reply. Left and Right step through asks that share a place. While replying only Enter and R act.
    /// Esc is the owner's. Returns whether it took the key.
    pub fn key(&mut self, keystroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(question) = self.shown().cloned() else { return false };
        if is_shift_tab(keystroke) {
            return self.step_back(cx);
        }
        if keystroke.modifiers.modified() {
            return false;
        }
        if keystroke.key == "enter" {
            self.primary(cx);
            return true;
        }
        if self.turn.is_some() && matches!(keystroke.key.as_str(), "left" | "right") {
            cx.emit(QuestionCardEvent::Turned { forward: keystroke.key == "right" });
            return true;
        }
        if self.place == Place::List && self.ask.is_some() {
            match keystroke.key.as_str() {
                "n" => {
                    self.open_note(window, cx);
                    return true;
                }
                "r" => {
                    self.toggle_reply(window, cx);
                    return true;
                }
                _ => {}
            }
        }
        if self.replying {
            return false;
        }
        if keystroke.key == "s" {
            return self.skip_question(cx);
        }
        let Some(option) = keystroke.key.parse::<usize>().ok().filter(|n| (1..=9).contains(n)) else { return false };
        if option == question.options.len() + 1 && question.other && self.no_own_words.is_none() {
            self.other_field(&question.id, window, cx).focus(window, cx);
            return true;
        }
        let Some(label) = question.options.get(option - 1).map(|o| o.label.clone()) else { return false };
        self.pick(&question.id, &label, question.multi, cx);
        true
    }

    fn selector(&self, part: &str) -> String {
        format!("question-{part}-{}", self.key)
    }
}

pub fn is_shift_tab(keystroke: &Keystroke) -> bool {
    let m = keystroke.modifiers;
    keystroke.key == "tab" && m.shift && !(m.platform || m.control || m.alt || m.function)
}

/// The card's outline on the fill of its place, for the card and for its settled form (t-aoxmeqhk): the page's own fill, and over a
/// terminal one the screen cannot show through.
pub fn panel(place: Place) -> Div {
    let fill = match place {
        Place::Transcript | Place::List => c("surface"),
        Place::OverTerminal | Place::OverChat => c("popover"),
    };
    div().flex().flex_col().min_w_0().gap(z(space::PART)).py(z(space::EDGE - 2.0)).rounded(z(tokens::radius::XL)).border_1().bg(fill).border_color(line())
}

/// The card's rim and the lines between its answers. A tint, since some themes set `border` to the fill of a popover (nord, solarized-dark).
fn line() -> Hsla {
    tokens::tint(c("foreground"), tokens::Tint::Fill)
}

/// A part of the panel that keeps clear of its rim.
pub fn inset() -> Div {
    div().min_w_0().px(z(space::EDGE))
}

/// A click on `control` is its own, also while it is disabled: a row under the card opens on a click that reaches it.
fn own_click(id: String, control: impl IntoElement) -> Stateful<Div> {
    div().id(SharedString::from(format!("{id}-click"))).flex_none().on_click(|_, _, cx| cx.stop_propagation()).child(control)
}

/// A footer's words that act: quieter than a button. `act` is None for one that can't act now, which fades in place.
fn quiet_action(selector: String, label: &'static str, tip: String, on: bool, act: Option<impl Fn(&ClickEvent, &mut Window, &mut App) + 'static>) -> Stateful<Div> {
    div()
        .id(SharedString::from(selector.clone()))
        .debug_selector(move || selector)
        .flex_none()
        .text_size(z(tokens::text::BODY))
        .text_color(if on { c("foreground") } else { c("muted") })
        .tooltip(ui::tip(tip))
        .map(|d| match act {
            Some(act) => d.cursor_pointer().hover(|s| s.text_color(c("foreground"))).on_click(act),
            None => d.opacity(tokens::fade::DISABLED),
        })
        .child(label)
}

/// What is picked: a circle for one answer, a square for several.
fn pick_mark(multi: bool, picked: bool) -> Div {
    let fill = c("accent");
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(z(MARK))
        // The middle of the label's first line.
        .mt(z(2.0))
        .border_1()
        .border_color(if picked { fill } else { c("dim") })
        .map(|d| if multi { d.rounded(z(tokens::radius::SM)) } else { d.rounded_full() })
        .when(picked, |d| d.bg(fill).child(ui::icon(Icon::Check, 11.0, ui::button::ink_on(fill))))
}

/// An answer's label, bold once picked. It has the room of the bold words from the start, so a pick never wraps or moves a line.
fn option_label(words: &str, picked: bool) -> Div {
    let bold = div().font_weight(FontWeight::SEMIBOLD).child(words.to_owned());
    div().relative().min_w_0().map(|d| if picked { d.child(bold) } else { d.child(bold.invisible()).child(div().absolute().inset_0().child(words.to_owned())) })
}

impl Render for QuestionCard {
    /// "One list" (Hayden, t-aoxmeqhk, option B of `design-docs/2026-12-28-question-card-options.html`): one outlined panel with thin
    /// lines between the answers, a circle or square that shows what is picked, and one filled button. The answer in the person's own
    /// words is the last row. A number shows at the end of a row where that key works; the other keys are in the tooltips. Three
    /// ways out stay apart: Skip leaves one question unanswered, Decline answers none, and Stop (the conversation's activity row,
    /// Esc) ends the agent's turn.
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(question) = self.shown().cloned() else { return div().into_any_element() };
        let key = self.key.clone();
        let count = self.questions.len();
        let stepped = count > 1;
        let step = self.step();
        let picked = self.picked.get(&question.id).cloned().unwrap_or_default();
        let card_selector = self.selector("card");
        let mut card = panel(self.place).debug_selector(move || card_selector);
        let (replying, sending) = (self.replying, self.sending);
        // Over a terminal the terminal has the keys.
        let numbered = self.place != Place::OverTerminal;
        // A card its owner arms shows its numbers only while armed, and none shows while a reply is open. They keep their room, so nothing moves.
        let keys_work = numbered && (!self.place.is_armed_by_owner() || self.armed);
        if self.place == Place::List && self.armed {
            card = card.border_color(c("pane_focus"));
        }
        let tip = move |words: &str, key: &str| if keys_work && !key.is_empty() { format!("{words} ({key})") } else { words.to_owned() };

        let mut about: Vec<AnyElement> = Vec::new();
        if !question.header.is_empty() {
            about.push(div().min_w_0().child(question.header.clone()).into_any_element());
        }
        if stepped {
            let selector = self.selector("steps");
            about.push(div().flex_none().debug_selector(move || selector).child(format!("{} of {count}", step + 1)).into_any_element());
        }
        if question.multi {
            about.push(div().flex_none().child(if about.is_empty() { "Pick any" } else { "pick any" }).into_any_element());
        }
        let has_top = !about.is_empty() || self.more > 0 || self.turn.is_some();
        let mut top = div().flex().items_center().gap(z(space::TIGHT)).text_size(z(tokens::text::DETAIL)).text_color(c("muted"));
        for (n, part) in about.into_iter().enumerate() {
            top = top.when(n > 0, |d| d.child("\u{b7}")).child(part);
        }
        if self.more > 0 {
            top = top.child(div().flex_1()).child(div().flex_none().child(format!("{} more waiting", self.more)));
        }
        if let Some((at, of)) = self.turn {
            let turn = |part: &str, icon, label: &str, key: &str, forward: bool, can: bool| {
                let selector = self.selector(part);
                let button = ui::icon_button(SharedString::from(selector.clone()), icon, false).size(z(20.0)).debug_selector(move || selector).tooltip(ui::tip(tip(label, key)));
                if can { button.on_click(cx.listener(move |_, _, _, cx| cx.emit(QuestionCardEvent::Turned { forward }))) } else { button.opacity(tokens::fade::DISABLED).cursor_default() }
            };
            let previous = turn("previous", Icon::ChevronLeft, "Previous question", "Left", false, at > 0);
            let next = turn("next", Icon::ChevronRight, "Next question", "Right", true, at + 1 < of);
            let selector = self.selector("turn");
            let words = div().debug_selector(move || selector).flex_none().child(format!("{} of {of} waiting", at + 1));
            top = top.child(div().flex_1()).child(previous).child(words).child(next);
        }
        let question_selector = self.selector("text");
        card = card.child(inset().when(has_top, |d| d.child(top)).child(
            div().debug_selector(move || question_selector).min_w_0().pt(z(space::TIGHT - 1.0)).text_size(z(tokens::text::TITLE)).font_weight(FontWeight::MEDIUM).child(question.question.clone()),
        ));
        if let Some(ask) = &self.ask {
            if let Some(body) = ask.body.clone() {
                let selector = self.selector("body");
                let markdown = crate::markdown::Body::new(format!("question-markdown-{key}"), body).from_machine(Some(ask.machine.clone()));
                let shown = inset().id(SharedString::from(selector.clone())).debug_selector(move || selector).text_size(z(tokens::text::BODY)).child(markdown);
                card = card.child(if self.place.floats() { shown.max_h(z(BODY_CAP)).overflow_y_scroll().occlude() } else { shown });
            }
            if !ask.links.is_empty() {
                let links = ask.links.iter().enumerate().map(|(n, link)| {
                    let (target, machine) = (link.target(&ask.machine), ask.machine.clone());
                    let id = format!("question-link-{key}-{n}");
                    let button = Button::new(SharedString::from(id.clone()), link.words(), ButtonKind::Secondary)
                        .compact()
                        .tab_stop()
                        .tip(link.url.clone())
                        .on_click(move |_, _, cx| crate::links::open_url_from(&target, Some(&machine), cx));
                    own_click(id, button)
                });
                card = card.child(inset().flex().flex_wrap().gap(z(space::TIGHT)).children(links));
            }
        }
        // A question with only a field has nothing to mark.
        let marked = !question.options.is_empty();
        let row = |o: usize, on: bool, words: Div| {
            let selector = format!("question-option-{key}-{step}-{o}");
            div()
                .id(SharedString::from(selector.clone()))
                .debug_selector(move || selector)
                .flex()
                // Top, not centre: the mark and the number stay on the first line of an answer that wraps.
                .items_start()
                .gap(z(space::OPTION))
                .min_h(z(tokens::size::LIST_ROW))
                .py(z(space::OPTION))
                .px(z(space::EDGE))
                .border_b_1()
                .border_color(line())
                .text_size(z(tokens::text::FIELD))
                .on_click(|_, _, cx| cx.stop_propagation())
                .when(replying, |d| d.opacity(tokens::fade::DISABLED))
                .when(!replying, |d| d.hover(|s| s.bg(c("row_step"))))
                .when(marked, |d| d.child(pick_mark(question.multi, on)))
                .child(words.flex_1().min_w_0())
                // The number keys end at 9.
                .when(numbered && o < 9, |d| {
                    let selector = format!("question-number-{key}-{step}-{o}");
                    let number = div().debug_selector(move || selector).flex_none().w(z(NUMBER)).pt(z(1.0)).text_right().text_size(z(tokens::text::DETAIL)).text_color(c("dim"));
                    d.child(number.when(!keys_work || replying, |d| d.invisible()).child((o + 1).to_string()))
                })
        };
        let mut rows = div().flex().flex_col().border_t_1().border_color(line());
        for (o, option) in question.options.iter().enumerate() {
            let on = picked.contains(&option.label);
            let (qid, label, multi) = (question.id.clone(), option.label.clone(), question.multi);
            // The description goes under the label, so long text wraps in whole lines instead of a ragged column beside it
            // (Hayden, t-ssntsrcd).
            let words = div()
                .flex()
                .flex_col()
                .child({
                    let selector = format!("question-option-label-{key}-{step}-{o}");
                    let mark = div().flex_none().text_size(z(tokens::text::DETAIL)).font_weight(FontWeight::SEMIBOLD).text_color(c("muted")).child("Recommended");
                    let label = option_label(option.words(), on).debug_selector(move || selector);
                    div().flex().flex_wrap().items_baseline().gap_x(z(space::ROW)).child(label).when(option.recommended, |d| d.child(mark))
                })
                .when(!option.description.is_empty(), |d| {
                    let selector = format!("question-option-text-{key}-{step}-{o}");
                    d.child(div().debug_selector(move || selector).min_w_0().text_size(z(tokens::text::DETAIL)).text_color(c("muted")).child(option.description.clone()))
                });
            rows = rows.child(row(o, on, words).when(!replying, |d| {
                d.cursor_pointer().active(|s| s.bg(tokens::tint(c("foreground"), tokens::Tint::Fill))).on_click(cx.listener(move |this, _, _, cx| this.pick(&qid, &label, multi, cx)))
            }));
        }
        if let Some(why) = self.no_own_words.clone().filter(|_| question.other) {
            let selector = format!("question-own-words-off-{key}-{step}");
            let words = div()
                .debug_selector(move || selector)
                .flex()
                .flex_col()
                .opacity(tokens::fade::INACTIVE)
                .child(div().text_color(c("muted")).child("Answer in your own words"))
                .child(div().text_size(z(tokens::text::DETAIL)).text_color(c("muted")).child(why));
            rows = rows.child(row(question.options.len(), false, words));
        } else if question.other {
            let field = self.other_field(&question.id, window, cx);
            let typed = question.long.is_none() && !field.value(cx).is_empty();
            rows = rows.child(row(question.options.len(), typed, div().child(field.element())));
        }
        card = card.child(rows);

        let words_open = if replying { self.reply.as_ref().map(|f| ("reply", f)) } else { self.note.as_ref().filter(|_| self.note_open).map(|f| ("note", f)) };
        if let Some((part, field)) = words_open {
            let selector = self.selector(part);
            card = card.child(
                inset().child(
                    div()
                        .id(SharedString::from(selector.clone()))
                        .debug_selector(move || selector)
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .min_h(z(tokens::size::MENU_ROW))
                        .px(z(space::ROW))
                        .py(z(space::TIGHT))
                        .rounded(z(tokens::radius::CONTROL))
                        .border_1()
                        .border_color(c("field_border"))
                        .text_size(z(tokens::text::FIELD))
                        .on_action(cx.listener(|this, _: &gpui_base::input::Escape, window, cx| {
                            if this.replying {
                                this.toggle_reply(window, cx);
                            } else {
                                this.toggle_note(window, cx);
                            }
                        }))
                        .child(Input::new(field)),
                ),
            );
        }
        if let Some(error) = self.error.clone() {
            card = card.child(inset().text_size(z(tokens::text::DETAIL)).text_color(ui::danger()).child(error));
        }

        let last = step + 1 >= count;
        let in_list = self.place == Place::List;
        let primary = |id: String, label: &'static str| Button::new(SharedString::from(id), label, ButtonKind::Primary).compact();
        let label = match (replying, last) {
            (true, _) => "Send reply",
            (false, true) => "Answer",
            (false, false) => "Next",
        };
        let answer = primary(self.selector("answer"), label)
            .tip(tip(if last || replying { "Send" } else { "Next question" }, "Enter"))
            .disabled(sending || replying && Self::words_of(self.reply.as_ref(), cx).is_empty())
            .on_click(cx.listener(|this, _, _, cx| this.primary(cx)));
        // An ask's button keeps the width of its longest words, so Reply does not move from under the pointer.
        let room = self.ask.is_some().then(|| div().h_0().overflow_hidden().invisible().child(primary(self.selector("answer-room"), "Send reply")));
        let note = self.ask.is_some().then(|| {
            Button::new(SharedString::from(self.selector("add-note")), "Add a note", ButtonKind::Secondary)
                .compact()
                .selected(self.note_open && !replying)
                .tip(tip("Send words with your answer", if in_list { "N" } else { "" }))
                .on_click(cx.listener(|this, _, window, cx| this.toggle_note(window, cx)))
        });
        let skip = stepped.then(|| {
            let act = (!replying).then(|| {
                cx.listener(|this: &mut Self, _: &ClickEvent, _, cx| {
                    this.skip_question(cx);
                })
            });
            quiet_action(self.selector("skip"), "Skip", tip("Leave this question unanswered", "S"), false, act)
        });
        let decline = quiet_action(
            self.selector("decline"),
            "Decline",
            if stepped { "Answer none of the questions" } else { "Give no answer" }.to_owned(),
            false,
            (!sending).then(|| cx.listener(|this: &mut Self, _: &ClickEvent, _, cx| this.decline(cx))),
        );
        let reply = self.ask.is_some().then(|| {
            let act = cx.listener(|this: &mut Self, _: &ClickEvent, window, cx| this.toggle_reply(window, cx));
            quiet_action(self.selector("write-reply"), "Reply", tip("Send words instead of an answer", if in_list { "R" } else { "" }), replying, Some(act))
        });
        // Back stays on the first question, faded, so Next and Answer never move (no layout shift).
        let back = stepped.then(|| {
            Button::new(SharedString::from(self.selector("back")), "Back", ButtonKind::Secondary)
                .compact()
                .tip(tip("Previous question", "Shift+Tab"))
                .disabled(step == 0 || replying || sending)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.step_back(cx);
                }))
        });
        let new_line = (numbered && question.long.is_some()).then(|| div().flex_none().text_size(z(tokens::text::DETAIL)).text_color(c("muted")).child("Shift+Enter starts a new line"));
        card.child(
            inset().flex().items_start().gap(z(space::ROW)).children(note.map(|b| own_click(self.selector("add-note"), b))).child(
                // In a narrow split the actions take a second line of their own, and the button stays last.
                div()
                    .flex()
                    .flex_1()
                    .flex_wrap()
                    .min_w_0()
                    .justify_end()
                    .items_center()
                    .gap_x(z(space::PART))
                    .gap_y(z(space::ROW))
                    .children(new_line)
                    .children(skip.map(|b| own_click(self.selector("skip"), b)))
                    .child(own_click(self.selector("decline"), decline))
                    .children(reply.map(|b| own_click(self.selector("write-reply"), b)))
                    .children(back.map(|b| own_click(self.selector("back"), b)))
                    .child(own_click(self.selector("answer"), answer).flex().flex_col().children(room)),
            ),
        )
        .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui's glob import brings its own `test` attribute.
    use super::{Answers, AskContext, Link, Place, Question, QuestionCard, QuestionOption, from_agent_tool, from_ask_record, pick_mark};
    use gpui::AppContext as _;
    use gpui::Styled as _;
    use serde_json::json;

    fn show<'a>(cx: &'a mut gpui::TestAppContext, card: QuestionCard) -> (gpui::Entity<QuestionCard>, &'a mut gpui::VisualTestContext) {
        cx.update(gpui_base::init);
        let (card, cx) = cx.add_window_view(|_, _| card);
        cx.run_until_parked();
        (card, cx)
    }

    #[test]
    fn a_picked_mark_follows_the_accent_and_not_blocked() {
        use crate::settings::{self, Settings};
        let colors = [("accent", "#22aa55"), ("blocked", "#ff00ff")].map(|(k, v)| (k.to_string(), v.to_string())).into();
        settings::set(Settings { theme: "graphite".into(), colors, ..Settings::default() });
        let accent = settings::parse_hex("#22aa55").unwrap();
        for multi in [true, false] {
            let mut mark = pick_mark(multi, true);
            assert_eq!(mark.style().background, Some(accent.into()));
            assert_eq!(mark.style().border_color, Some(accent));
        }
    }

    fn press(card: &gpui::Entity<QuestionCard>, cx: &mut gpui::VisualTestContext, key: &'static str) -> bool {
        let keystroke = gpui::Keystroke::parse(key).unwrap();
        let taken = card.update_in(cx, |card, window, cx| card.key(&keystroke, window, cx));
        cx.run_until_parked();
        taken
    }

    fn ask_record(body: &str) -> serde_json::Value {
        json!({"machine": "box", "body": body, "links": [{"url": "https://example.com/plan", "title": "Plan"}, {"url": "/srv/notes.md"}],
            "questions": [{"id": "q1", "question": "Which store?", "options": [{"label": "Join table"}, {"label": "JSON column"}], "other": true}]})
    }

    fn ask_card(place: Place, body: &str) -> QuestionCard {
        let record = ask_record(body);
        QuestionCard::new("a1", from_ask_record(&record), place).ask(AskContext::from_record(&record))
    }

    #[gpui::test]
    fn n_and_r_work_only_on_a_card_in_a_list(cx: &mut gpui::TestAppContext) {
        for place in [Place::Transcript, Place::OverTerminal] {
            let (card, cx) = show(cx, ask_card(place, ""));
            assert!(!press(&card, cx, "n") && !press(&card, cx, "r"), "{place:?}: the letter starts a message");
        }
        let (card, cx) = show(cx, ask_card(Place::List, ""));
        assert!(press(&card, cx, "n"));
        assert!(cx.debug_bounds("question-note-a1").is_some());
        cx.simulate_input("nr");
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(cx.debug_bounds("question-note-a1").is_none(), "Esc closes the note");

        assert!(press(&card, cx, "r"));
        assert!(cx.debug_bounds("question-reply-a1").is_some());
        assert!(!press(&card, cx, "1"), "the options take no key");
        assert!(press(&card, cx, "r"), "R again leaves Reply");
        assert!(cx.debug_bounds("question-reply-a1").is_none());
        assert!(press(&card, cx, "1"));
    }

    struct Narrow(gpui::Entity<QuestionCard>);

    impl gpui::Render for Narrow {
        fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl gpui::IntoElement {
            use gpui::{ParentElement as _, Styled as _};
            gpui::div().flex().flex_col().w(gpui::px(340.0)).child(self.0.clone())
        }
    }

    #[gpui::test]
    fn in_a_narrow_split_a_pick_moves_nothing_and_every_action_stays_in_the_card(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_base::init);
        let label = "One table of tags with a link table between the tags and the cards";
        let question = json!({"id": "q1", "question": "Which store?", "options": [{"label": label, "recommended": true}, {"label": "JSON column"}], "other": true});
        let record = json!({"machine": "local", "questions": [question, {"id": "q2", "question": "Which checks?", "options": [], "other": true}]});
        let card = cx.new(|_| QuestionCard::new("n1", from_ask_record(&record), Place::Transcript).ask(AskContext::from_record(&record)));
        let (_view, cx) = cx.add_window_view(|_, _| Narrow(card.clone()));
        cx.run_until_parked();
        let parts = ["question-card-n1", "question-option-n1-0-0", "question-option-label-n1-0-0", "question-option-n1-0-1", "question-option-n1-0-2", "question-answer-n1"];
        let places = |cx: &mut gpui::VisualTestContext| parts.map(|part| cx.debug_bounds(part).unwrap_or_else(|| panic!("{part}")));
        let before = places(cx);
        assert!(press(&card, cx, "1"));
        assert_eq!(places(cx), before);
        let outline = before[0];
        for part in ["add-note", "skip", "decline", "write-reply", "back", "answer"] {
            let name: &'static str = format!("question-{part}-n1").leak();
            let bounds = cx.debug_bounds(name).unwrap_or_else(|| panic!("{name}"));
            assert!(bounds.left() >= outline.left() && bounds.right() <= outline.right() && bounds.bottom() <= outline.bottom(), "{name}: {bounds:?} in {outline:?}");
        }
    }

    #[gpui::test]
    fn a_number_shows_only_where_its_key_works(cx: &mut gpui::TestAppContext) {
        let (_card, cx) = show(cx, ask_card(Place::OverTerminal, ""));
        assert!(cx.debug_bounds("question-number-a1-0-0").is_none(), "the terminal has the keys");
        let (_card, cx) = show(cx, ask_card(Place::Transcript, ""));
        assert!(cx.debug_bounds("question-number-a1-0-0").is_some() && cx.debug_bounds("question-number-a1-0-2").is_some());
    }

    #[gpui::test]
    fn an_agents_own_question_has_no_note_reply_body_or_links(cx: &mut gpui::TestAppContext) {
        let tool = json!({"name": "AskUserQuestion", "input": {"body": "no", "links": [{"url": "https://example.com"}], "questions": [{"question": "Which?", "options": [{"label": "A"}]}]}});
        let (card, cx) = show(cx, QuestionCard::new("t1", from_agent_tool(&tool), Place::List));
        assert!(cx.debug_bounds("question-decline-t1").is_some());
        for part in ["question-add-note-t1", "question-write-reply-t1", "question-body-t1", "question-link-t1-0"] {
            assert!(cx.debug_bounds(part).is_none(), "{part}");
        }
        assert!(!press(&card, cx, "n") && !press(&card, cx, "r"));
    }

    #[gpui::test]
    fn an_ask_shows_its_body_between_question_and_options_and_opens_its_links(cx: &mut gpui::TestAppContext) {
        let body = "A paragraph.\n\n".repeat(30);
        let (_card, cx) = show(cx, ask_card(Place::OverTerminal, &body));
        let question = cx.debug_bounds("question-text-a1").expect("the question");
        let shown = cx.debug_bounds("question-body-a1").expect("the body");
        let option = cx.debug_bounds("question-option-a1-0-0").expect("an option");
        assert!(question.bottom() <= shown.top() && shown.bottom() <= option.top(), "{question:?} {shown:?} {option:?}");
        assert!(f32::from(shown.size.height) <= super::BODY_CAP, "over a terminal the body is capped: {shown:?}");
        assert!(cx.debug_bounds("question-link-a1-1").is_some());
        let link = cx.debug_bounds("question-link-a1-0").expect("the link");
        cx.simulate_click(link.center(), gpui::Modifiers::none());
        assert_eq!(cx.opened_url().as_deref(), Some("https://example.com/plan"));
    }

    #[test]
    fn a_recommended_answer_loses_only_its_mark() {
        let read = |label: &str| {
            let option = from_agent_tool(&json!({"name": "AskUserQuestion", "input": {"questions": [{"question": "q", "options": [{"label": label}]}]}}))[0].options[0].clone();
            (option.words().to_owned(), option.recommended, option.label)
        };
        assert_eq!(read("Postgres (Recommended)"), ("Postgres".to_owned(), true, "Postgres (Recommended)".to_owned()));
        assert_eq!(read("Recommended reading"), ("Recommended reading".to_owned(), false, "Recommended reading".to_owned()));
    }

    #[test]
    fn an_asks_flag_marks_recommended_and_its_label_stays_as_it_came() {
        let options = json!([{"label": "Postgres", "recommended": true}, {"label": "SQLite (Recommended)"}]);
        let q = &from_ask_record(&json!({"questions": [{"id": "q1", "question": "Which?", "options": options}]}))[0];
        let read: Vec<(&str, bool)> = q.options.iter().map(|o| (o.words(), o.recommended)).collect();
        assert_eq!(read, [("Postgres", true), ("SQLite (Recommended)", false)]);
    }

    #[test]
    fn a_link_reads_as_its_title_or_a_short_address_and_a_path_opens_on_its_machine() {
        let link = |url: &str, title: Option<&str>| Link { url: url.into(), title: title.map(str::to_owned) };
        assert_eq!(link("https://www.example.com/a/", None).words(), "example.com/a");
        assert_eq!(link("https://example.com", Some("The plan")).words(), "The plan");
        assert_eq!(link("https://example.com/a#b", None).target("box"), "https://example.com/a#b");
        for (url, path) in [("/srv/a b/#1?%.md", "/srv/a b/#1?%.md"), ("C:\\Users\\me\\a.md", "C:/Users/me/a.md"), ("/srv/current/../notes.md", "/srv/current/../notes.md")] {
            let target = link(url, None).target("box");
            assert_eq!(crate::file_link::FileLink::parse(&target), Ok(crate::file_link::FileLink { machine: "box".into(), path: path.into() }), "{target}");
        }
    }

    #[test]
    fn question_tools_of_claude_and_codex_read_alike() {
        let claude = json!({"name": "AskUserQuestion", "input": {"questions": [{"question": "Which database?", "header": "DB", "options": [{"label": "Postgres", "description": "server"}], "multiSelect": true}]}});
        assert_eq!(
            from_agent_tool(&claude),
            [Question {
                id: "Which database?".into(),
                header: "DB".into(),
                question: "Which database?".into(),
                options: vec![QuestionOption { label: "Postgres".into(), description: "server".into(), recommended: false, marked: false }],
                multi: true,
                other: true,
                long: None
            }]
        );
        let codex = json!({"name": "request_user_input", "input": {"questions": [{"id": "db", "question": "Which?", "options": [], "isOther": false}]}});
        let q = &from_agent_tool(&codex)[0];
        assert_eq!((q.id.as_str(), q.other, q.multi), ("db", false, false));
        let neutral =
            json!({"name": "ask_person", "input": {"questions": [{"id": "answer", "header": "Pick", "question": "Which?", "options": [{"label": "A"}], "isOther": true}], "piDialog": "select"}});
        let q = &from_agent_tool(&neutral)[0];
        assert_eq!((q.id.as_str(), q.other, q.options.len()), ("answer", true, 1));
        assert!(from_agent_tool(&json!({"name": "Bash", "input": {"questions": []}})).is_empty());
    }

    #[test]
    fn a_question_of_several_lines_carries_the_text_to_edit() {
        let long = |more: serde_json::Value| {
            let mut q = json!({"id": "answer", "question": "Edit", "options": [], "isOther": true});
            q.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            from_agent_tool(&json!({"name": "ask_person", "input": {"questions": [q]}}))[0].long.clone()
        };
        assert_eq!(long(json!({"multiline": true, "prefill": "one\n two"})).as_deref(), Some("one\n two"));
        assert_eq!((long(json!({"multiline": true})).as_deref(), long(json!({}))), (Some(""), None));
    }

    /// An editor's answer is its whole text: untouched, with its own spaces and lines, or emptied.
    #[gpui::test]
    fn a_text_to_edit_answers_as_it_stands(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_base::init);
        let questions = from_agent_tool(
            &json!({"name": "ask_person", "input": {"questions": [{"id": "answer", "question": "Edit", "options": [], "isOther": true, "multiline": true, "prefill": "one\n  two\n"}]}}),
        );
        let (card, cx) = cx.add_window_view(|_, _| QuestionCard::new("d1", questions, Place::Transcript));
        let answer = |cx: &mut gpui::VisualTestContext| card.read_with(cx, |card, cx| card.answers(cx).merged());
        let is = |text: &str| std::collections::BTreeMap::from([("answer".to_owned(), vec![text.to_owned()])]);
        assert_eq!(answer(cx), is("one\n  two\n"));
        for text in ["a\n\n  b \n", ""] {
            card.update_in(cx, |card, window, cx| card.type_other(text, window, cx)).unwrap();
            assert_eq!(answer(cx), is(text));
        }
    }

    #[gpui::test]
    fn enter_answers_a_text_to_edit_and_shift_enter_breaks_its_line(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_base::init);
        let questions =
            from_agent_tool(&json!({"name": "ask_person", "input": {"questions": [{"id": "answer", "question": "Edit", "options": [], "isOther": true, "multiline": true, "prefill": "one"}]}}));
        let (card, cx) = cx.add_window_view(|_, _| QuestionCard::new("d1", questions, Place::Transcript));
        let answered = std::rc::Rc::new(std::cell::Cell::new(0));
        let seen = answered.clone();
        cx.update(|_, cx| {
            cx.subscribe(&card, move |_, event: &super::QuestionCardEvent, _| {
                if matches!(event, super::QuestionCardEvent::Answered(_)) {
                    seen.set(seen.get() + 1);
                }
            })
            .detach();
        });
        card.update_in(cx, |card, window, cx| card.key(&gpui::Keystroke::parse("1").unwrap(), window, cx));
        cx.run_until_parked();
        cx.simulate_input("!");
        cx.simulate_keystrokes("shift-enter");
        assert_eq!(answered.get(), 0, "shift-enter breaks the line");
        let text = card.read_with(cx, |card, cx| card.answers(cx).merged()["answer"][0].clone());
        assert_eq!(text, "one!\n", "the caret starts after the text");
        cx.simulate_keystrokes("enter");
        assert_eq!(answered.get(), 1);
    }

    #[test]
    fn an_ask_record_of_several_questions_reads_each_with_its_own_id_and_options() {
        let ask = json!({"id": "a-3", "questions": [
            {"id": "q1", "question": "Which store?", "header": "Storage", "options": [{"label": "Join table"}, {"label": "JSON column"}], "other": true},
            {"id": "q2", "question": "Which checks?", "multi": true, "options": [{"label": "Unit"}, {"label": "Box"}, {"label": "iOS"}], "other": true},
            {"id": "q3", "question": "Ship today?", "header": "Release", "options": [{"label": "Yes"}, {"label": "No"}], "other": false}]});
        let questions = from_ask_record(&ask);
        let read: Vec<(&str, &str, &str, usize, bool, bool)> = questions.iter().map(|q| (q.id.as_str(), q.header.as_str(), q.question.as_str(), q.options.len(), q.multi, q.other)).collect();
        assert_eq!(read, [("q1", "Storage", "Which store?", 2, false, true), ("q2", "", "Which checks?", 3, true, true), ("q3", "Release", "Ship today?", 2, false, false)]);
    }

    #[test]
    fn merged_answers_put_typed_text_after_the_picks() {
        let answers = Answers {
            picked: [("Store".to_owned(), vec!["Store A".to_owned()])].into(),
            typed: [("Store".to_owned(), "a view".to_owned()), ("Window".to_owned(), "an hour".to_owned())].into(),
            note: None,
        };
        let merged = answers.merged();
        assert_eq!(merged["Store"], ["Store A", "a view"]);
        assert_eq!(merged["Window"], ["an hour"]);
    }
}
