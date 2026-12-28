//! The one question card (Hayden, t-78n6n09z): every source that asks the person converts its questions to
//! [`Question`]s, and [`QuestionCard`] draws them in direction A (t-uld14ueb) wherever they show, in the conversation's
//! transcript and in the strip over an agent's terminal. The sources today are an agent's own question tool (claude's
//! AskUserQuestion, codex's request_user_input, and the neutral `ask_person` tool that the ACP and pi adapters make for
//! elicitation and extension dialogs; [`from_agent_tool`]) and a `ktrl ask` record ([`from_ask_record`]).
//! The card only says what the person chose ([`QuestionCardEvent`]); its owner sends that to the source's op.

use std::collections::{BTreeMap, HashMap};

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_base::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use serde_json::Value;

use crate::settings::{color as c, z};
use crate::ui::{self, Button, ButtonKind, Icon, sidebar_icons, tokens};

/// The card's spaces, from the conversation's spacing table (t-x3z7psac).
mod space {
    /// Between a label and its detail, and between the card's rows.
    pub const TIGHT: f32 = 4.0;
    pub const HAIR: f32 = 2.0;
    /// Between the items laid out on one row.
    pub const ROW: f32 = 8.0;
    /// Inside an option row, left and right.
    pub const STACK: f32 = 6.0;
    /// Around the card's edge: the compact list keeps its rows close to the rim (t-uld14ueb).
    pub const ASK: f32 = 10.0;
}

/// `ktrlr_ops::agent::conversation::QUESTION_TOOL`: the app does not link ktrlr-ops, so the name is repeated here.
const ASK_PERSON: &str = "ask_person";

/// `ktrlr_ops::agent::asks::question_id(0)`: the id of an ask's first question.
const ASK_FIRST_QUESTION: &str = "q1";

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
    pub label: String,
    pub description: String,
}

impl QuestionOption {
    /// The label without the mark that agents put at its end for the answer they would pick, and whether it had one. The answer goes
    /// back with the label as it came.
    fn words(&self) -> (&str, bool) {
        self.label.strip_suffix(" (Recommended)").map_or((self.label.as_str(), false), |label| (label, true))
    }
}

fn text(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_owned()
}

fn options_of(question: &Value) -> Vec<QuestionOption> {
    question["options"].as_array().into_iter().flatten().map(|o| QuestionOption { label: text(&o["label"]), description: text(&o["description"]) }).collect()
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
            options: options_of(q),
            multi: q["multiSelect"] == true,
            other: !codex || q["isOther"] == true,
            long: (q["multiline"] == true).then(|| text(&q["prefill"])),
        })
        .collect()
}

/// The questions of a `ktrl ask` record (`ask.create`), keyed by their ids (`q1`, `q2`). A record without
/// `questions`, from a daemon older than the field, holds one question, keyed `q1` as that daemon would name it. A
/// question takes typed text unless it says `other: false`.
pub fn from_ask_record(ask: &Value) -> Vec<Question> {
    let question =
        |id: String, q: &Value| Question { id, header: text(&q["header"]), question: text(&q["question"]), options: options_of(q), multi: q["multi"] == true, other: q["other"] != false, long: None };
    match ask["questions"].as_array().filter(|questions| !questions.is_empty()) {
        Some(questions) => questions.iter().map(|q| question(text(&q["id"]), q)).collect(),
        None => vec![question(ASK_FIRST_QUESTION.to_owned(), ask)],
    }
}

/// What the person chose, by question id. Picks and typed text stay apart, because the sources take them differently.
#[derive(Debug, Default, PartialEq)]
pub struct Answers {
    pub picked: BTreeMap<String, Vec<String>>,
    pub typed: BTreeMap<String, String>,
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
    /// Decline: answer none of the questions.
    Declined,
    /// The card changed size, so a list that holds it measures it again.
    Resized,
}

/// Where the card sits. In the transcript the person's keys reach it and its footer shows them; over a terminal the
/// terminal keeps the keys, and the card needs a fill the screen cannot show through.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Place {
    Transcript,
    OverTerminal,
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
    error: Option<String>,
}

impl EventEmitter<QuestionCardEvent> for QuestionCard {}

impl QuestionCard {
    pub fn new(key: impl Into<String>, questions: Vec<Question>, place: Place) -> Self {
        QuestionCard { key: key.into(), questions, place, step: 0, picked: HashMap::new(), others: HashMap::new(), more: 0, error: None }
    }

    pub fn set_more(&mut self, more: usize, cx: &mut Context<Self>) {
        if self.more != more {
            self.more = more;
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
                InputEvent::PressEnter { shift: false, .. } => this.advance(cx),
                InputEvent::Change => this.changed(cx),
                _ => {}
            })
            .detach();
            Field::Lines(field)
        } else {
            let field = cx.new(|cx| InputState::new(window, cx).placeholder("Reply in your own words"));
            cx.subscribe(&field, |this, _, event: &InputEvent, cx| match event {
                InputEvent::PressEnter { .. } => this.advance(cx),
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
        if self.step() == 0 {
            return false;
        }
        self.step = self.step() - 1;
        self.changed(cx);
        true
    }

    /// Leaves the shown question unanswered and goes on: its picks and typed text go, so its id is left out of the
    /// answers, and on the last question the rest are sent. Only a card of several questions has it.
    fn skip_question(&mut self, cx: &mut Context<Self>) -> bool {
        if self.questions.len() < 2 {
            return false;
        }
        let Some(question) = self.shown().map(|q| q.id.clone()) else { return false };
        self.picked.remove(&question);
        self.others.remove(&question);
        self.advance(cx);
        true
    }

    fn decline(&mut self, cx: &mut Context<Self>) {
        cx.emit(QuestionCardEvent::Declined);
    }

    /// Every question's picks and typed text so far.
    pub fn answers(&self, cx: &App) -> Answers {
        let picked = self.picked.iter().filter(|(_, labels)| !labels.is_empty()).map(|(q, labels)| (q.clone(), labels.clone())).collect();
        let mut typed: BTreeMap<String, String> = self.others.iter().map(|(q, field)| (q.clone(), field.value(cx))).filter(|(_, t)| !t.is_empty()).collect();
        // Text to edit answers as it stands: unchanged, or emptied.
        for (id, prefill) in self.questions.iter().filter_map(|q| Some((&q.id, q.long.as_ref()?))) {
            typed.insert(id.clone(), self.others.get(id).map_or_else(|| prefill.clone(), |field| field.value(cx)));
        }
        Answers { picked, typed }
    }

    /// Puts `text` in the shown question's Other field, as `conversation.question` does with `other`.
    pub fn type_other(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) -> Result<(), String> {
        let Some(question) = self.shown().filter(|q| q.other).map(|q| q.id.clone()) else { return Err("this question takes no typed answer".to_owned()) };
        self.other_field(&question, window, cx).set(text, window, cx);
        self.changed(cx);
        Ok(())
    }

    /// The card's keys while the conversation's composer is empty: a number picks that option of the shown question
    /// (the number after the last option goes to the Other field), Enter goes to the next question or answers on the
    /// last, Shift+Tab goes back a question, and S skips the shown question of a card of several. Esc stays Stop.
    /// Returns whether it took the key.
    pub fn key(&mut self, keystroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(question) = self.shown().cloned() else { return false };
        if is_shift_tab(keystroke) {
            return self.step_back(cx);
        }
        if keystroke.modifiers.modified() {
            return false;
        }
        if keystroke.key == "enter" {
            self.advance(cx);
            return true;
        }
        if keystroke.key == "s" {
            return self.skip_question(cx);
        }
        let Some(option) = keystroke.key.parse::<usize>().ok().filter(|n| (1..=9).contains(n)) else { return false };
        if option == question.options.len() + 1 && question.other {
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

/// A key the card answers to, as a chip in the footer or beside a link.
pub fn key_hint(keys: impl Into<SharedString>) -> Div {
    ui::button::kbd(keys, c("dim"), ui::button::key_wash())
}

/// An option's number, the key that picks it: filled in `foreground` once picked.
fn number_badge(number: usize, picked: bool) -> Div {
    let (ink, fill) = if picked { (c("canvas"), c("foreground")) } else { (c("dim"), ui::button::key_wash()) };
    ui::button::kbd(number.to_string(), ink, fill).justify_center().min_w(z(20.0))
}

/// The card's fills (Hayden, #18, option B of `designs/2026-12-16-question-card-contrast.html`). In the transcript the
/// card is a raised panel like the composer. A row takes a tint of `foreground` and a border, stronger once picked, so each answer
/// reads as a button (Hayden, t-ztxojn1x), and not `selected`: a theme may set `selected` opaque at about the `raised` step, where
/// the row would vanish into the card.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Look {
    fill: Hsla,
    rim: Hsla,
    lifted: bool,
    picked: Hsla,
}

impl Look {
    fn of(place: Place) -> Look {
        let picked = tokens::tint(c("foreground"), tokens::Tint::Fill);
        match place {
            Place::Transcript => Look { fill: c("raised"), rim: c("panel_border"), lifted: true, picked },
            Place::OverTerminal => Look { fill: c("popover"), rim: c("border"), lifted: false, picked },
        }
    }
}

impl Render for QuestionCard {
    /// Direction A (Hayden, t-uld14ueb): a compact, keyboard-first list with no accent, on the raised fill of [`Look`]. One numbered 28 px row
    /// per option with its description under the label, the reply in the person's own words as the last numbered row, and a footer of key hints, Decline and
    /// Next or Answer. Three ways out stay apart: Skip question leaves one question unanswered, Decline answers none,
    /// and Stop (the conversation's activity row, Esc) ends the agent's turn.
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(question) = self.shown().cloned() else { return div().into_any_element() };
        let look = Look::of(self.place);
        let key = self.key.clone();
        let count = self.questions.len();
        let stepped = count > 1;
        let step = self.step();
        let picked = self.picked.get(&question.id).cloned().unwrap_or_default();
        let card_selector = self.selector("card");
        let mut card = div().debug_selector(move || card_selector).flex().flex_col().min_w_0().gap(z(space::TIGHT)).p(z(space::ASK)).rounded(z(tokens::radius::LG)).border_1();
        card = card
            .bg(look.fill)
            .border_color(look.rim)
            .when(look.lifted, |d| d.shadow(vec![BoxShadow { color: c("shadow"), offset: point(px(0.0), px(4.0)), blur_radius: px(14.0), spread_radius: px(0.0), inset: false }]));

        let mut top = div().flex().items_center().gap(z(space::TIGHT)).px(z(space::HAIR)).text_size(z(tokens::text::DETAIL)).text_color(c("muted"));
        if !question.header.is_empty() {
            top = top.child(question.header.clone());
        }
        if stepped {
            let selector = self.selector("steps");
            let place = format!("{} of {count}", step + 1);
            top = top.when(!question.header.is_empty(), |d| d.child("\u{b7}")).child(div().debug_selector(move || selector).child(place));
        }
        top = top.child(div().flex_1());
        if self.more > 0 {
            top = top.child(div().text_color(c("dim")).child(format!("{} more waiting", self.more)));
        }
        if stepped {
            let selector = self.selector("skip");
            top = top.child(
                div()
                    .id(SharedString::from(selector.clone()))
                    .debug_selector(move || selector)
                    .flex()
                    .items_center()
                    .gap(z(space::TIGHT))
                    .cursor_pointer()
                    .hover(|s| s.text_color(c("foreground")))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.skip_question(cx);
                    }))
                    .child("Skip question")
                    .when(self.place == Place::Transcript, |d| d.child(key_hint("S"))),
            );
        }
        let question_selector = self.selector("text");
        card = card.when(!question.header.is_empty() || stepped || self.more > 0, |d| d.child(top)).child(
            div()
                .flex()
                .items_baseline()
                .gap(z(space::TIGHT))
                .px(z(space::HAIR))
                .pb(z(space::TIGHT))
                .text_size(z(tokens::text::TITLE))
                // A bare string in a flex row lays out at its one-line width and runs past the card (t-cnjj6smh).
                .child(div().debug_selector(move || question_selector).flex_1().min_w_0().child(question.question.clone()))
                .when(question.multi, |d| d.child(div().flex_none().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child("pick any"))),
        );
        let row = |o: usize, on: bool| {
            let selector = format!("question-option-{key}-{step}-{o}");
            div()
                .id(SharedString::from(selector.clone()))
                .debug_selector(move || selector)
                .flex()
                // Top, not centre: a label and its number stay on the first line of a description that wraps.
                .items_start()
                .gap(z(space::ROW))
                .min_h(z(tokens::size::MENU_ROW))
                // Less the border, so an answer of one line keeps the height of a menu row.
                .py(z(space::TIGHT - 1.0))
                .px(z(space::STACK))
                .rounded(z(tokens::radius::MD))
                .border_1()
                .border_color(tokens::tint(c("foreground"), if on { tokens::Tint::Edge } else { tokens::Tint::Fill }))
                .text_size(z(tokens::text::BODY))
                .bg(if on { look.picked } else { tokens::tint(c("foreground"), tokens::Tint::Wash) })
                .hover(|s| s.bg(tokens::tint(c("foreground"), tokens::Tint::Fill)))
                .child(number_badge(o + 1, on))
        };
        for (o, option) in question.options.iter().enumerate() {
            let on = picked.contains(&option.label);
            let (qid, label, multi) = (question.id.clone(), option.label.clone(), question.multi);
            card = card.child(
                row(o, on)
                    .cursor_pointer()
                    .active(|s| s.bg(tokens::tint(c("foreground"), tokens::Tint::Edge)))
                    .on_click(cx.listener(move |this, _, _, cx| this.pick(&qid, &label, multi, cx)))
                    // The description goes under the label, across the card after the number, so long text wraps in
                    // whole lines instead of a ragged column beside the label (Hayden, t-ssntsrcd).
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .child({
                                let selector = format!("question-option-label-{key}-{step}-{o}");
                                let (words, recommended) = option.words();
                                let mark = div().flex_none().text_size(z(tokens::text::DETAIL)).font_weight(FontWeight::SEMIBOLD).text_color(c("muted")).child("Recommended");
                                let label = div().debug_selector(move || selector).min_w_0().child(words.to_owned());
                                div().flex().flex_wrap().items_baseline().gap_x(z(space::STACK)).child(label).when(recommended, |d| d.child(mark))
                            })
                            .when(!option.description.is_empty(), |d| {
                                let selector = format!("question-option-text-{key}-{step}-{o}");
                                d.child(div().debug_selector(move || selector).min_w_0().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(option.description.clone()))
                            }),
                    )
                    .when(on, |d| d.child(ui::icon(Icon::Check, sidebar_icons::ROW_ICON, c("foreground")))),
            );
        }
        if question.other {
            let field = self.other_field(&question.id, window, cx);
            let typed = question.long.is_none() && !field.value(cx).is_empty();
            card = card.child(row(question.options.len(), typed).child(div().flex_1().min_w_0().child(field.element())));
        }
        if let Some(error) = self.error.clone() {
            card = card.child(div().px(z(space::HAIR)).text_size(z(tokens::text::DETAIL)).text_color(ui::danger()).child(error));
        }

        let last = step + 1 >= count;
        let choices = question.options.len() + usize::from(question.other);
        let mut hints = Vec::new();
        if self.place == Place::Transcript {
            hints = vec![
                key_hint(if choices == 1 { "1".to_owned() } else { format!("1\u{2013}{choices}") }).into_any_element(),
                if question.options.is_empty() { "type" } else { "pick" }.into_any_element(),
                key_hint("\u{21b5}").into_any_element(),
                if last { "answer" } else { "next" }.into_any_element(),
            ];
            if question.long.is_some() {
                hints.extend([key_hint("\u{21e7}\u{21b5}").into_any_element(), "new line".into_any_element()]);
            }
            if stepped {
                hints.extend([key_hint("\u{21e7}\u{21e5}").into_any_element(), "back".into_any_element()]);
            }
        }
        let decline = self.selector("decline");
        let answer = Button::new(SharedString::from(self.selector("answer")), if last { "Answer" } else { "Next" }, ButtonKind::Secondary)
            .compact()
            .when(self.place == Place::Transcript, |b| b.kbd("\u{21b5}"))
            .on_click(cx.listener(|this, _, _, cx| this.advance(cx)));
        card.child(
            div()
                .flex()
                .items_center()
                .gap(z(space::ROW))
                .pt(z(space::TIGHT))
                .px(z(space::HAIR))
                .child(div().flex().flex_1().min_w_0().overflow_hidden().items_center().gap(z(space::TIGHT)).text_size(z(tokens::text::CAPTION)).text_color(c("dim")).children(hints))
                .child(
                    div()
                        .id(SharedString::from(decline.clone()))
                        .debug_selector(move || decline)
                        .flex_none()
                        .cursor_pointer()
                        .text_size(z(tokens::text::DETAIL))
                        .text_color(c("muted"))
                        .underline()
                        .hover(|s| s.text_color(c("foreground")))
                        .on_click(cx.listener(|this, _, _, cx| this.decline(cx)))
                        .child("Decline"),
                )
                // Back stays on the first question, faded, so Next and Answer never move (no layout shift).
                .when(stepped, |d| {
                    d.child(Button::new(SharedString::from(self.selector("back")), "Back", ButtonKind::Secondary).compact().disabled(step == 0).on_click(cx.listener(|this, _, _, cx| {
                        this.step_back(cx);
                    })))
                })
                .child(answer),
        )
        .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui's glob import brings its own `test` attribute.
    use super::{Answers, Place, Question, QuestionCard, QuestionOption, from_agent_tool, from_ask_record};
    use serde_json::json;

    #[test]
    fn a_recommended_answer_loses_only_its_mark() {
        let option = |label: &str| QuestionOption { label: label.into(), description: String::new() };
        assert_eq!(option("Postgres (Recommended)").words(), ("Postgres", true));
        assert_eq!(option("Recommended reading").words(), ("Recommended reading", false));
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
                options: vec![QuestionOption { label: "Postgres".into(), description: "server".into() }],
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

    #[test]
    fn an_ask_record_without_questions_reads_as_one_question() {
        let ask =
            json!({"id": "a-1", "question": "Which store?", "header": "Storage", "multi": true, "options": [{"label": "Join table", "description": "one row per tag"}, {"label": "JSON column"}]});
        assert_eq!(
            from_ask_record(&ask),
            [Question {
                id: "q1".into(),
                header: "Storage".into(),
                question: "Which store?".into(),
                options: vec![QuestionOption { label: "Join table".into(), description: "one row per tag".into() }, QuestionOption { label: "JSON column".into(), description: String::new() }],
                multi: true,
                other: true,
                long: None
            }]
        );
        assert!(!from_ask_record(&json!({"id": "a-2", "question": "Go?", "other": false}))[0].other, "other: false takes no typed text");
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
        let ask = json!({"id": "a-3", "question": "Which store?", "header": "Storage", "options": [{"label": "Join table"}, {"label": "JSON column"}], "other": true, "questions": [
            {"id": "q1", "question": "Which store?", "header": "Storage", "options": [{"label": "Join table"}, {"label": "JSON column"}], "other": true},
            {"id": "q2", "question": "Which checks?", "multi": true, "options": [{"label": "Unit"}, {"label": "Box"}, {"label": "iOS"}], "other": true},
            {"id": "q3", "question": "Ship today?", "header": "Release", "options": [{"label": "Yes"}, {"label": "No"}], "other": false}]});
        let questions = from_ask_record(&ask);
        let read: Vec<(&str, &str, &str, usize, bool, bool)> = questions.iter().map(|q| (q.id.as_str(), q.header.as_str(), q.question.as_str(), q.options.len(), q.multi, q.other)).collect();
        assert_eq!(read, [("q1", "Storage", "Which store?", 2, false, true), ("q2", "", "Which checks?", 3, true, true), ("q3", "Release", "Ship today?", 2, false, false)]);
    }

    #[test]
    fn merged_answers_put_typed_text_after_the_picks() {
        let answers =
            Answers { picked: [("Store".to_owned(), vec!["Store A".to_owned()])].into(), typed: [("Store".to_owned(), "a view".to_owned()), ("Window".to_owned(), "an hour".to_owned())].into() };
        let merged = answers.merged();
        assert_eq!(merged["Store"], ["Store A", "a view"]);
        assert_eq!(merged["Window"], ["an hour"]);
    }
}
