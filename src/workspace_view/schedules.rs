//! The Schedules section: the manifest's schedules as a list (name, timing in words, next and last run, an on switch),
//! each opening in place into its editor (name, a time picker, the prompt, what a missed time does, the ID under
//! Advanced) with the machine's actions for a saved one. Every edit waits for the page's Save, like the rest of the form;
//! the actions (Pause, Run now) act at once because they are the machine's state, not the manifest's.

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_base::input::{InputEvent, InputState, TextareaState};
use ktrlr_proto::slug::slugify;

use super::data::{self, Schedule, SchedulePreview, ScheduleSpec};
use super::timing::{self, REPEATS, Repeat, Timing, WEEK};
use super::{SWITCH_OP, WorkspaceView, machine_of, strings};
use crate::settings::{color as c, z};
use crate::ui::form::{form_field, text_area_field, text_control, text_field};
use crate::ui::form_section::Section;
use crate::ui::{self, Button, ButtonKind, Icon, tokens};

/// What the machine said about one cron, kept with the cron it was asked about so a late answer for an older text is dropped.
#[derive(Default)]
struct Preview {
    cron: String,
    answer: Option<Result<SchedulePreview, String>>,
}

/// One schedule of the manifest while it is being edited.
pub(super) struct ScheduleEdit {
    /// Stable across removals, so element ids and handlers keep pointing at their row.
    pub(super) key: u64,
    /// It came from the daemon: its ID names a schedule that exists, so it is fixed.
    pub(super) saved: bool,
    pub(super) open: bool,
    pub(super) advanced: bool,
    /// The person typed the ID, so it no longer follows the name.
    id_typed: bool,
    pub(super) id: Entity<InputState>,
    pub(super) name: Entity<InputState>,
    /// The typed cron of a Custom repeat.
    pub(super) cron: Entity<InputState>,
    pub(super) at: Entity<InputState>,
    pub(super) minute: Entity<InputState>,
    pub(super) day: Entity<InputState>,
    pub(super) prompt: Entity<TextareaState>,
    repeat: Repeat,
    weekday: u32,
    pub(super) disabled: bool,
    pub(super) skip_missed: bool,
    preview: Preview,
    _subscriptions: Vec<Subscription>,
}

/// What is wrong with one schedule, by the field that shows it. `needs` are empty required fields, shown quietly;
/// the rest are values the daemon would refuse, shown in the danger colour.
#[derive(Default, Debug, PartialEq)]
pub(super) struct Problems {
    pub name: Option<(String, bool)>,
    pub id: Option<(String, bool)>,
    pub when: Option<(String, bool)>,
    pub prompt: Option<(String, bool)>,
}

impl Problems {
    pub fn any(&self) -> bool {
        self.name.is_some() || self.id.is_some() || self.when.is_some() || self.prompt.is_some()
    }

    fn first(&self) -> Option<&(String, bool)> {
        self.name.as_ref().or(self.id.as_ref()).or(self.when.as_ref()).or(self.prompt.as_ref())
    }
}

fn value(state: &Entity<InputState>, cx: &App) -> String {
    state.read(cx).value().trim().to_owned()
}

impl ScheduleEdit {
    /// The cron the picker holds, or why it holds none.
    pub(super) fn cron_text(&self, cx: &App) -> Result<String, &'static str> {
        let clock = || timing::parse_clock(&value(&self.at, cx)).ok_or(strings::BAD_TIME);
        let mut t = Timing { repeat: self.repeat, weekday: self.weekday, ..Timing::default() };
        match self.repeat {
            Repeat::Custom => {
                let typed = value(&self.cron, cx);
                return if typed.is_empty() { Err(strings::NEEDS_CRON) } else { Ok(typed) };
            }
            Repeat::Hourly => t.minute = timing::parse_minute(&value(&self.minute, cx)).ok_or(strings::BAD_MINUTE)?,
            Repeat::Monthly => {
                t.day = timing::parse_day(&value(&self.day, cx)).ok_or(strings::BAD_DAY)?;
                (t.hour, t.minute) = clock()?;
            }
            Repeat::Daily | Repeat::Weekdays | Repeat::Weekly => (t.hour, t.minute) = clock()?,
        }
        Ok(timing::write(&t).unwrap_or_default())
    }

    pub(super) fn spec(&self, cx: &App) -> ScheduleSpec {
        let id = value(&self.id, cx);
        ScheduleSpec {
            name: data::unnamed(&id, value(&self.name, cx)),
            id,
            cron: self.cron_text(cx).unwrap_or_default(),
            prompt: self.prompt.read(cx).value().trim().to_owned(),
            disabled: self.disabled,
            skip_missed: self.skip_missed,
        }
    }

    pub(super) fn has_focus(&self, window: &Window, cx: &App) -> bool {
        [&self.id, &self.name, &self.cron, &self.at, &self.minute, &self.day].iter().any(|s| s.read(cx).focus_handle(cx).is_focused(window)) || self.prompt.read(cx).focus_handle(cx).is_focused(window)
    }

    fn preview_error(&self, cron: &str) -> Option<String> {
        match &self.preview.answer {
            Some(Ok(answer)) if self.preview.cron == cron => answer.error.clone(),
            _ => None,
        }
    }

    /// Checked against the whole list, since IDs must differ.
    pub(super) fn problems(&self, others: &[ScheduleSpec], cx: &App) -> Problems {
        let spec = self.spec(cx);
        let mut p = Problems::default();
        if spec.id.is_empty() {
            p.name = Some((strings::NEEDS_NAME.to_owned(), true));
        } else if !spec.id.chars().all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-') {
            p.id = Some((strings::schedule_bad_id(&spec.id), false));
        } else if others.iter().filter(|o| o.id == spec.id).count() > 1 {
            p.id = Some((strings::schedule_duplicate_id(&spec.id), false));
        }
        p.when = match self.cron_text(cx) {
            Err(why) => Some((why.to_owned(), why == strings::NEEDS_CRON)),
            Ok(cron) if cron.split_whitespace().count() != 5 && !cron.starts_with('@') => Some((strings::BAD_CRON.to_owned(), false)),
            Ok(cron) => self.preview_error(&cron).map(|e| (e, false)),
        };
        if spec.prompt.is_empty() {
            p.prompt = Some((strings::NEEDS_PROMPT.to_owned(), true));
        }
        p
    }
}

/// A field's problem under it: quiet for a field still to fill, red for a value that is wrong.
fn problem_line(problem: Option<&(String, bool)>) -> Option<Div> {
    problem.map(|(text, needs)| div().text_size(z(tokens::text::DETAIL)).text_color(if *needs { c("dim") } else { ui::danger() }).child(text.clone()))
}

fn with_problem(field: impl IntoElement, problem: Option<&(String, bool)>) -> Div {
    div().flex().flex_col().gap(z(6.0)).child(field).children(problem_line(problem))
}

impl WorkspaceView {
    pub(super) fn new_schedule_edit(&mut self, spec: &ScheduleSpec, saved: bool, window: &mut Window, cx: &mut Context<Self>) -> ScheduleEdit {
        let key = self.next_schedule_key;
        self.next_schedule_key += 1;
        let read = timing::read(&spec.cron);
        let field = |placeholder: String, value: String, window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| {
                let mut state = InputState::new(window, cx).placeholder(placeholder);
                state.set_value(value, window, cx);
                state
            })
        };
        let id = field(strings::SCHEDULE_ID_PLACEHOLDER.to_owned(), spec.id.clone(), window, cx);
        let name_placeholder = if saved { spec.id.clone() } else { strings::SCHEDULE_NAME_PLACEHOLDER.to_owned() };
        let name = field(name_placeholder, spec.name.clone(), window, cx);
        let custom = if read.repeat == Repeat::Custom { spec.cron.clone() } else { String::new() };
        let cron = field(strings::SCHEDULE_CRON_PLACEHOLDER.to_owned(), custom, window, cx);
        let at = field("09:00".to_owned(), timing::clock(read.hour, read.minute), window, cx);
        let minute = field("0".to_owned(), read.minute.to_string(), window, cx);
        let day = field("1".to_owned(), read.day.to_string(), window, cx);
        let prompt = cx.new(|cx| {
            let mut state = TextareaState::new(window, cx).placeholder(strings::SCHEDULE_PROMPT_PLACEHOLDER).rows(3);
            state.set_value(spec.prompt.clone(), window, cx);
            state
        });
        let changed = |this: &mut Self, event: &InputEvent, cx: &mut Context<Self>| {
            if let InputEvent::Change = event {
                this.failure = None;
                cx.notify();
            }
        };
        let timing_changed = move |this: &mut Self, _: &Entity<InputState>, event: &InputEvent, window: &mut Window, cx: &mut Context<Self>| {
            if let InputEvent::Change = event {
                this.failure = None;
                this.request_preview(key, window, cx);
                cx.notify();
            }
        };
        let _subscriptions = vec![
            cx.subscribe_in(&id, window, move |this, state, event: &InputEvent, _, cx| {
                if let InputEvent::Change = event {
                    let typed = value(state, cx);
                    if let Some(edit) = this.schedule_edits.iter_mut().find(|e| e.key == key) {
                        edit.id_typed = typed != slugify(&value(&edit.name, cx));
                    }
                }
                changed(this, event, cx)
            }),
            cx.subscribe_in(&name, window, move |this, state, event: &InputEvent, window, cx| {
                if let InputEvent::Change = event {
                    let slug = slugify(&value(state, cx));
                    if let Some(edit) = this.schedule_edits.iter().find(|e| e.key == key && !e.saved && !e.id_typed) {
                        edit.id.clone().update(cx, |s, cx| s.set_value(slug, window, cx));
                    }
                }
                changed(this, event, cx)
            }),
            cx.subscribe_in(&prompt, window, move |this, _, event: &InputEvent, _, cx| changed(this, event, cx)),
            cx.subscribe_in(&cron, window, timing_changed),
            cx.subscribe_in(&at, window, timing_changed),
            cx.subscribe_in(&minute, window, timing_changed),
            cx.subscribe_in(&day, window, timing_changed),
        ];
        ScheduleEdit {
            key,
            saved,
            open: false,
            advanced: false,
            id_typed: saved,
            id,
            name,
            cron,
            at,
            minute,
            day,
            prompt,
            repeat: read.repeat,
            weekday: read.weekday,
            disabled: spec.disabled,
            skip_missed: spec.skip_missed,
            preview: Preview::default(),
            _subscriptions,
        }
    }

    pub(super) fn schedule_specs(&self, cx: &App) -> Vec<ScheduleSpec> {
        self.schedule_edits.iter().map(|e| e.spec(cx)).collect()
    }

    pub(super) fn schedule_focused(&self, window: &Window, cx: &App) -> bool {
        self.schedule_edits.iter().any(|e| e.has_focus(window, cx))
    }

    /// Whether any schedule has a problem Save must wait for, the machine's word on a cron included.
    pub(super) fn schedules_blocked(&self, cx: &App) -> bool {
        let specs = self.schedule_specs(cx);
        self.schedule_edits.iter().any(|e| e.problems(&specs, cx).any())
    }

    pub(super) fn add_schedule(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.editable() {
            return;
        }
        let mut edit = self.new_schedule_edit(&ScheduleSpec { cron: timing::write(&Timing::default()).unwrap_or_default(), ..ScheduleSpec::default() }, false, window, cx);
        edit.open = true;
        edit.name.read(cx).focus_handle(cx).focus(window, cx);
        let key = edit.key;
        for other in &mut self.schedule_edits {
            other.open = false;
        }
        self.schedule_edits.push(edit);
        self.failure = None;
        self.request_preview(key, window, cx);
        cx.notify();
    }

    pub(super) fn remove_schedule(&mut self, key: u64, cx: &mut Context<Self>) {
        if !self.editable() {
            return;
        }
        self.schedule_edits.retain(|e| e.key != key);
        self.failure = None;
        cx.notify();
    }

    pub(super) fn edit_schedule(&mut self, key: u64, change: impl FnOnce(&mut ScheduleEdit), cx: &mut Context<Self>) {
        if !self.editable() {
            return;
        }
        if let Some(edit) = self.schedule_edits.iter_mut().find(|e| e.key == key) {
            change(edit);
            self.failure = None;
            cx.notify();
        }
    }

    /// One schedule open at a time: opening one folds the rest.
    pub(super) fn toggle_schedule(&mut self, key: u64, window: &mut Window, cx: &mut Context<Self>) {
        for edit in &mut self.schedule_edits {
            edit.open = edit.key == key && !edit.open;
        }
        self.request_preview(key, window, cx);
        cx.notify();
    }

    pub(super) fn pick_repeat(&mut self, key: u64, repeat: Repeat, window: &mut Window, cx: &mut Context<Self>) {
        if !self.editable() {
            return;
        }
        let Some(edit) = self.schedule_edits.iter_mut().find(|e| e.key == key) else { return };
        // Custom starts from the cron the preset wrote, so the person edits it rather than starting over.
        if repeat == Repeat::Custom
            && edit.repeat != Repeat::Custom
            && let Ok(cron) = edit.cron_text(cx)
        {
            edit.cron.clone().update(cx, |s, cx| s.set_value(cron, window, cx));
        }
        edit.repeat = repeat;
        self.failure = None;
        self.request_preview(key, window, cx);
        cx.notify();
    }

    /// Asks the workspace's machine when the open schedule's cron comes due, once per new text.
    pub(super) fn request_preview(&mut self, key: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(edit) = self.schedule_edits.iter_mut().find(|e| e.key == key && e.open) else { return };
        let Ok(cron) = edit.cron_text(cx) else { return };
        if edit.preview.cron == cron && edit.preview.answer.is_some() {
            return;
        }
        edit.preview = Preview { cron: cron.clone(), answer: None };
        let machine = self.machine.clone();
        let asked = cron.clone();
        self.load(
            window,
            cx,
            move |b| b.schedule_preview(&machine, &asked),
            move |this, result, _, cx| {
                if let Some(edit) = this.schedule_edits.iter_mut().find(|e| e.key == key && e.preview.cron == cron) {
                    edit.preview.answer = Some(result.map_err(|f| f.message.to_string()));
                    cx.notify();
                }
            },
        );
    }

    fn runtime_of(&self, edit: &ScheduleEdit, cx: &App) -> Option<&Schedule> {
        let id = value(&edit.id, cx);
        self.schedules.iter().find(|s| edit.saved && s.id == id)
    }

    /// The list row's second line: the timing in words, then what the machine says, or the first problem.
    fn schedule_detail(&self, edit: &ScheduleEdit, spec: &ScheduleSpec, problems: &Problems, saved: Option<&ScheduleSpec>, cx: &App) -> Div {
        let line = div().flex().items_center().gap(z(6.0)).min_w_0().text_size(z(tokens::text::DETAIL)).text_color(c("dim"));
        if let Some((problem, _)) = problems.first() {
            return line.child(div().truncate().text_color(ui::danger()).child(problem.clone()));
        }
        let words = timing::describe(&spec.cron).map_or_else(|| div().font_family(ui::mono()).child(spec.cron.clone()), |w| div().child(w));
        let mut rest: Vec<String> = Vec::new();
        match self.runtime_of(edit, cx) {
            _ if saved != Some(spec) => rest.push(strings::NOT_SAVED.to_owned()),
            _ if spec.disabled => rest.push(strings::SCHEDULE_OFF.to_owned()),
            Some(schedule) => {
                if schedule.paused {
                    rest.push(strings::STATE_PAUSED.to_owned());
                } else if !schedule.on {
                    rest.push(strings::off_on(machine_of(&schedule.workspace)));
                } else if let Some(next) = &schedule.next {
                    rest.push(format!("Next {}", ui::time::local_date_time(next)));
                }
                if let Some(last) = &schedule.last {
                    rest.push(strings::last_run(&ui::ago_long(&last.at), &last.status));
                }
            }
            None => {}
        }
        let failed = self.runtime_of(edit, cx).and_then(|s| s.last.as_ref()).is_some_and(|l| l.status == "failed") && saved == Some(spec);
        let mut parts = vec![div().flex_none().child(words).into_any_element()];
        for part in rest {
            let is_failure = failed && part.starts_with(strings::LAST_FAILED_PREFIX);
            parts.push(div().flex_none().child("\u{b7}").into_any_element());
            parts.push(div().min_w_0().truncate().when(is_failure, |d| d.text_color(ui::danger())).child(part).into_any_element());
        }
        line.children(parts)
    }

    fn schedule_list_row(&self, edit: &ScheduleEdit, problems: &Problems, saved: Option<&ScheduleSpec>, cx: &mut Context<Self>) -> Stateful<Div> {
        let key = edit.key;
        let spec = edit.spec(cx);
        let editable = self.editable();
        let title = if spec.name.is_empty() { if spec.id.is_empty() { strings::NEW_SCHEDULE.to_owned() } else { spec.id.clone() } } else { spec.name.clone() };
        let detail = self.schedule_detail(edit, &spec, problems, saved, cx);
        let switch = ui::Switch::new(("ws-schedule-on", key), !edit.disabled).disabled(!editable).label(strings::SCHEDULE_ON).on_change({
            let view = cx.entity();
            move |_, _, cx| view.update(cx, |this, cx| this.edit_schedule(key, |e| e.disabled = !e.disabled, cx))
        });
        div()
            .id(("ws-schedule-row", key))
            .flex()
            .items_center()
            .gap(z(10.0))
            .w_full()
            .min_h(z(ui::setting::ROW_MIN))
            .px(z(ui::setting::PAD_X))
            .py(z(8.0))
            .cursor_pointer()
            .hover(|s| s.bg(c("hover")))
            .on_click(cx.listener(move |this, _, window, cx| this.toggle_schedule(key, window, cx)))
            .child(ui::icon(if edit.open { Icon::ChevronDown } else { Icon::ChevronRight }, 12.0, c("dim")))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(z(ui::setting::TEXT_GAP))
                    .child(div().truncate().text_size(z(tokens::text::FIELD)).text_color(c("foreground")).when(edit.disabled, |d| d.opacity(tokens::fade::INACTIVE)).child(title))
                    .child(detail),
            )
            // The switch is the row's own control: a click on it flips the schedule and leaves the row folded as it was.
            .child(div().id(("ws-schedule-on-slot", key)).flex_none().on_click(|_, _, cx| cx.stop_propagation()).child(switch))
    }

    fn timing_fields(&self, edit: &ScheduleEdit, window: &Window, cx: &mut Context<Self>) -> Div {
        let key = edit.key;
        let focused = |state: &Entity<InputState>| state.read(cx).focus_handle(cx).is_focused(window);
        let small = |label: &'static str, state: &Entity<InputState>, focused: bool| div().w(z(132.0)).flex_none().child(form_field(label, false, text_control(state, focused)));
        let repeats = REPEATS.iter().fold(ui::segmented(), |seg, repeat| {
            let repeat = *repeat;
            seg.child(
                ui::segment(SharedString::from(format!("ws-schedule-repeat-{key}-{}", repeat.label())), repeat.label(), None, edit.repeat == repeat)
                    .on_click(cx.listener(move |this, _, window, cx| this.pick_repeat(key, repeat, window, cx))),
            )
        });
        let weekdays = WEEK.iter().fold(ui::segmented(), |seg, (n, short, _)| {
            let n = *n;
            seg.child(ui::segment(SharedString::from(format!("ws-schedule-day-{key}-{n}")), *short, None, edit.weekday == n).on_click(cx.listener(move |this, _, window, cx| {
                this.edit_schedule(key, |e| e.weekday = n, cx);
                this.request_preview(key, window, cx);
            })))
        });
        let at = || small(strings::AT, &edit.at, focused(&edit.at));
        let detail = match edit.repeat {
            Repeat::Hourly => div().flex().gap(z(12.0)).child(small(strings::MINUTES_PAST, &edit.minute, focused(&edit.minute))),
            Repeat::Daily | Repeat::Weekdays => div().flex().gap(z(12.0)).child(at()),
            Repeat::Weekly => div().flex().flex_wrap().items_end().gap(z(12.0)).child(form_field(strings::ON_DAY, false, weekdays)).child(at()),
            Repeat::Monthly => div().flex().gap(z(12.0)).child(small(strings::DAY_OF_MONTH, &edit.day, focused(&edit.day))).child(at()),
            Repeat::Custom => div()
                .flex()
                .flex_col()
                .gap(z(6.0))
                .child(form_field(strings::SCHEDULE_CRON, false, div().font_family(ui::mono()).child(text_control(&edit.cron, focused(&edit.cron)))))
                .child(div().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(strings::CRON_HINT)),
        };
        div().flex().flex_col().gap(z(12.0)).child(form_field(strings::WHEN, false, div().flex().child(repeats))).child(detail)
    }

    fn preview_line(&self, edit: &ScheduleEdit, problems: &Problems) -> Div {
        let line = div().text_size(z(tokens::text::DETAIL)).text_color(c("dim"));
        if let Some(problem) = problem_line(problems.when.as_ref()) {
            return problem;
        }
        match &edit.preview.answer {
            None => line.child(strings::CHECKING),
            Some(Err(message)) => line.child(format!("Couldn't check the times: {message}")),
            Some(Ok(answer)) if answer.next.is_empty() => line.child(strings::NEVER_DUE),
            Some(Ok(answer)) => line.child(format!("Next: {}", answer.next.iter().map(|at| ui::time::local_date_time(at)).collect::<Vec<_>>().join(" \u{b7} "))),
        }
    }

    fn schedule_panel(&self, edit: &ScheduleEdit, problems: &Problems, window: &Window, cx: &mut Context<Self>) -> Div {
        let key = edit.key;
        let focused = |state: &Entity<InputState>| state.read(cx).focus_handle(cx).is_focused(window);
        let (name_focused, id_focused) = (focused(&edit.name), focused(&edit.id));
        let prompt_focused = edit.prompt.read(cx).focus_handle(cx).is_focused(window);
        let machine = strings::machine_words(&self.machine);
        let missed = ui::segmented()
            .child(
                ui::segment(("ws-schedule-missed-run", key), strings::MISSED_RUN, None, !edit.skip_missed)
                    .on_click(cx.listener(move |this, _, _, cx| this.edit_schedule(key, |e| e.skip_missed = false, cx))),
            )
            .child(
                ui::segment(("ws-schedule-missed-skip", key), strings::MISSED_SKIP, None, edit.skip_missed)
                    .on_click(cx.listener(move |this, _, _, cx| this.edit_schedule(key, |e| e.skip_missed = true, cx))),
            );
        // An ID problem shows under the name while Advanced is folded, so it is never hidden.
        let (name_problem, id_problem) = if edit.advanced { (problems.name.as_ref(), problems.id.as_ref()) } else { (problems.name.as_ref().or(problems.id.as_ref()), None) };
        let advanced = div()
            .id(("ws-schedule-advanced", key))
            .flex()
            .items_center()
            .gap(z(6.0))
            .cursor_pointer()
            .text_size(z(tokens::text::BODY))
            .text_color(c("muted"))
            .hover(|s| s.text_color(c("foreground")))
            .on_click(cx.listener(move |this, _, _, cx| {
                if let Some(e) = this.schedule_edits.iter_mut().find(|e| e.key == key) {
                    e.advanced = !e.advanced;
                    cx.notify();
                }
            }))
            .child(ui::icon(if edit.advanced { Icon::ChevronDown } else { Icon::ChevronRight }, 12.0, c("dim")))
            .child(strings::ADVANCED)
            .when(!edit.advanced, |d| d.child(div().text_color(c("dim")).font_family(ui::mono()).text_size(z(tokens::text::DETAIL)).child(value(&edit.id, cx))));
        let id_hint = if edit.saved { strings::ID_FIXED } else { strings::ID_FROM_NAME };
        div()
            .flex()
            .flex_col()
            .gap(z(16.0))
            .px(z(ui::setting::PAD_X))
            .pt(z(4.0))
            .pb(z(16.0))
            .child(with_problem(text_field(strings::NAME, false, &edit.name, name_focused), name_problem))
            .child(div().flex().flex_col().gap(z(8.0)).child(self.timing_fields(edit, window, cx)).child(self.preview_line(edit, problems)))
            .child(with_problem(div().id(("ws-schedule-prompt", key)).child(text_area_field(strings::SCHEDULE_PROMPT, false, &edit.prompt, prompt_focused, 96.0)), problems.prompt.as_ref()))
            .child(form_field(
                strings::if_missed(&machine),
                false,
                div().flex().flex_col().gap(z(6.0)).child(div().flex().child(missed)).child(div().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(if edit.skip_missed {
                    strings::MISSED_SKIP_ABOUT
                } else {
                    strings::MISSED_RUN_ABOUT
                })),
            ))
            .child(div().flex().flex_col().gap(z(10.0)).child(advanced).when(edit.advanced, |d| {
                d.child(with_problem(text_field(strings::SCHEDULE_ID, false, &edit.id, id_focused), id_problem)).child(div().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(id_hint))
            }))
            .child(self.schedule_footer(edit, cx))
    }

    /// What the machine does with a saved schedule, and its actions; Remove for every row.
    fn schedule_footer(&self, edit: &ScheduleEdit, cx: &mut Context<Self>) -> Div {
        let key = edit.key;
        let runtime = self.runtime_of(edit, cx).cloned();
        let editable = self.editable();
        let mut footer = div().flex().flex_wrap().items_center().gap(z(8.0)).pt(z(12.0)).border_t_1().border_color(c("border"));
        footer = footer.child(div().flex_1().min_w(z(160.0)).text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(match &runtime {
            Some(schedule) => {
                let mut words = strings::runs_on(machine_of(&schedule.workspace), schedule.stopped.as_deref());
                if let Some(last) = &schedule.last {
                    words.push_str(&format!(" \u{b7} {}", strings::last_run(&ui::ago_long(&last.at), &last.status)));
                    if let Some(error) = last.error.as_deref().filter(|_| last.status == "failed") {
                        words.push_str(&format!(": {error}"));
                    }
                }
                words
            }
            None if edit.saved => strings::SCHEDULES_LOADING.to_owned(),
            None => strings::SAVE_TO_RUN.to_owned(),
        }));
        if let Some(schedule) = runtime {
            let actionable = self.schedule_actionable(&schedule);
            let switchable = self.schedule_switchable(&schedule);
            let (pause_op, pause_label) = if schedule.paused { ("schedule.resume", strings::RESUME) } else { ("schedule.pause", strings::PAUSE) };
            let (pause_id, run_id) = (schedule.id.clone(), schedule.id.clone());
            footer = footer
                .child(self.job_switch_row(key, &schedule, switchable, cx))
                .child(
                    Button::new(("ws-schedule-pause", key), pause_label, ButtonKind::Secondary)
                        .compact()
                        .disabled(!actionable)
                        .on_click(cx.listener(move |this, _, window, cx| this.schedule_action(pause_op, &pause_id, window, cx))),
                )
                .child(
                    Button::new(("ws-schedule-run", key), strings::RUN_NOW, ButtonKind::Secondary)
                        .compact()
                        .disabled(!actionable)
                        .on_click(cx.listener(move |this, _, window, cx| this.schedule_action("schedule.run", &run_id, window, cx))),
                );
        }
        footer.when(!self.read_only(), |d| {
            d.child(
                Button::new(("ws-schedule-remove", key), strings::REMOVE_SCHEDULE, ButtonKind::Secondary)
                    .compact()
                    .danger_ink()
                    .disabled(!editable)
                    .on_click(cx.listener(move |this, _, _, cx| this.remove_schedule(key, cx))),
            )
        })
    }

    /// The schedule's switch on the workspace's machine, as the plugin page draws a job: the switch top-aligned with the name, the
    /// timing muted under it, and why it is off as the tooltip. The manifest's disabled flag does not matter: the switch says where
    /// it would fire once enabled.
    fn job_switch_row(&self, key: u64, schedule: &Schedule, switchable: bool, cx: &mut Context<Self>) -> Stateful<Div> {
        let machine = machine_of(&schedule.workspace);
        let reason = crate::sidebar_list::off_reason(machine, schedule.on, schedule.new, schedule.stopped.as_deref());
        let id = schedule.id.clone();
        let switch = ui::Switch::new(("ws-schedule-job-switch", key), schedule.on).disabled(!switchable).label(strings::run_on(&strings::machine_words(machine))).on_change({
            let view = cx.entity();
            move |_, window, cx| view.update(cx, |this, cx| this.schedule_action(SWITCH_OP, &id, window, cx))
        });
        div()
            .id(("ws-schedule-job", key))
            .flex()
            .items_start()
            .gap(z(10.0))
            .flex_none()
            .child(switch)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(z(ui::setting::TEXT_GAP))
                    .min_w_0()
                    .child(div().truncate().text_size(z(tokens::text::BODY)).text_color(c("foreground")).child(schedule.name.clone()))
                    .child(div().truncate().font_family(ui::mono()).text_size(z(tokens::text::DETAIL)).text_color(c("muted")).child(schedule.cron.clone())),
            )
            .when_some(reason, |d, reason| d.tooltip(move |_, cx| cx.new(|_| ui::Tip(reason.clone().into())).into()))
    }

    /// Scrolls the page so the schedule's row sits near the top. It measures at paint time, when the row's place is
    /// known, and runs once.
    fn reveal(&self, key: u64) -> impl IntoElement {
        let scroll = self.scroll.clone();
        let reveal = self.reveal_schedule.clone();
        gpui::canvas(
            |_, _, _| {},
            move |bounds, _, window, _| {
                if reveal.get() != Some(key) {
                    return;
                }
                reveal.set(None);
                let view = scroll.bounds();
                let offset = scroll.offset();
                let y = (offset.y - (bounds.top() - view.top() - z(12.0))).clamp(-scroll.max_offset().y, px(0.0));
                scroll.set_offset(point(offset.x, y));
                window.refresh();
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
    }

    pub(super) fn schedule_section(&self, window: &Window, cx: &mut Context<Self>) -> Section {
        let quiet = |text: String| div().text_size(z(tokens::text::BODY)).text_color(c("dim")).child(text);
        let specs = self.schedule_specs(cx);
        let saved: Vec<ScheduleSpec> = self.detail.as_ref().map(|d| d.schedules.clone()).unwrap_or_default();
        let status = match &self.schedules_load {
            Load::Failed(message) => Some(quiet(format!("Could not list their state: {message}"))),
            _ => None,
        };
        let empty = self.schedule_edits.is_empty().then(|| quiet(if self.load == Load::Ready(()) { strings::NO_SCHEDULES } else { strings::SCHEDULES_LOADING }.to_owned()));
        let rows: Vec<AnyElement> = self
            .schedule_edits
            .iter()
            .map(|edit| {
                let problems = edit.problems(&specs, cx);
                let saved_spec = saved.iter().find(|s| edit.saved && s.id == value(&edit.id, cx));
                let row = self.schedule_list_row(edit, &problems, saved_spec, cx);
                let reveal = (self.reveal_schedule.get() == Some(edit.key)).then(|| self.reveal(edit.key));
                div().relative().flex().flex_col().child(row).when(edit.open, |d| d.child(self.schedule_panel(edit, &problems, window, cx))).children(reveal).into_any_element()
            })
            .collect();
        let list = (!rows.is_empty()).then(|| ui::setting::card(rows));
        let body = div().flex().flex_col().gap(z(10.0)).children(status).children(empty).children(list).when(!self.read_only(), |d| {
            d.child(
                div().flex().child(
                    Button::new("ws-schedule-add", strings::ADD_SCHEDULE, ButtonKind::Secondary)
                        .with_icon(Icon::Plus)
                        .disabled(!self.editable())
                        .on_click(cx.listener(|this, _, window, cx| this.add_schedule(window, cx))),
                ),
            )
        });
        Section::new("ws-section-schedules", strings::SCHEDULES, strings::SCHEDULES_ABOUT, body)
    }
}

type Load = super::Load;
