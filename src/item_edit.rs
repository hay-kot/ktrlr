//! Edit session, chat, terminal or task: its name and its tags in one dialog,
//! and the remote of a session whose create failed, so a retry clones another. As
//! tight as the Rename prompt (`defaults/mods/prompt`), which Hayden likes. Every
//! taggable kind uses this one dialog, so tags have no second editor. Cancel is
//! on the left and Save on the right; Enter saves and Esc cancels, unless the
//! tag field has a use for them (a tag to commit, a suggestion to close). The
//! window turns the answer into the kind's writes.

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_base::input::{Input, InputEvent, InputState};

use crate::session_tags::{TagChange, diff};
use crate::settings::{color as c, z};
use crate::ui::{TagInput, TagInputEvent, tag_input};

/// What the dialog edits; the kind decides its words and whether a name can be empty.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditKind {
    Session,
    Chat,
    /// An empty name gives the terminal its automatic one back.
    Terminal,
    Task,
}

impl EditKind {
    fn word(self) -> &'static str {
        match self {
            EditKind::Session => "session",
            EditKind::Chat => "chat",
            EditKind::Terminal => "terminal",
            EditKind::Task => "task",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum ItemEditEvent {
    Cancel,
    Save(Saved),
}

/// What a save changed: `name` and `remote` only when they changed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Saved {
    pub name: Option<String>,
    pub tags: TagChange,
    pub remote: Option<String>,
}

pub struct ItemEdit {
    id: String,
    kind: EditKind,
    name_was: String,
    tags_were: Vec<String>,
    name: Entity<InputState>,
    tags: Entity<TagInput>,
    /// The remote it had and its field, for a failed create only.
    remote: Option<(String, Entity<InputState>)>,
    error: Option<String>,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<ItemEditEvent> for ItemEdit {}

impl ItemEdit {
    /// `placeholder` is what the name field shows when empty: a terminal's automatic name.
    pub fn new(id: impl Into<String>, kind: EditKind, name: String, placeholder: Option<String>, tags: Vec<String>, known: Vec<String>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let placeholder = placeholder.unwrap_or_else(|| match kind {
            EditKind::Task => "Title".to_owned(),
            kind => format!("{}{} name", kind.word()[..1].to_uppercase(), &kind.word()[1..]),
        });
        let name_input = cx.new(|cx| {
            let mut state = InputState::new(window, cx).placeholder(placeholder);
            state.set_value(name.clone(), window, cx);
            state
        });
        let tag_field = cx.new(|cx| TagInput::new(tags.clone(), known, "Add a tag", window, cx));
        let mut subscriptions = vec![
            cx.subscribe_in(&name_input, window, |this, _, event: &InputEvent, _, cx| match event {
                InputEvent::PressEnter { .. } => this.save(cx),
                InputEvent::Change => {
                    this.error = None;
                    cx.notify();
                }
                _ => {}
            }),
            cx.subscribe(&tag_field, |this, _, event: &TagInputEvent, cx| match event {
                TagInputEvent::Submit => this.save(cx),
                TagInputEvent::Cancel => cx.emit(ItemEditEvent::Cancel),
                TagInputEvent::Change(_) => cx.notify(),
            }),
        ];
        let weak = cx.entity().downgrade();
        // Esc anywhere outside the tag field closes; the tag field answers its own keys.
        subscriptions.push(cx.intercept_keystrokes(move |event, window, cx| {
            let k = &event.keystroke;
            if k.key != "escape" || k.modifiers.modified() {
                return;
            }
            let Some(this) = weak.upgrade() else { return };
            if this.read(cx).tags.read(cx).focus_handle(cx).is_focused(window) {
                return;
            }
            this.update(cx, |_, cx| cx.emit(ItemEditEvent::Cancel));
            cx.stop_propagation();
        }));
        ItemEdit { id: id.into(), kind, name_was: name, tags_were: tags, name: name_input, tags: tag_field, remote: None, error: None, focus: cx.focus_handle(), _subscriptions: subscriptions }
    }

    /// Adds the Remote field, holding `was`: only for a session whose create failed (`session.update` refuses any other).
    pub fn with_remote(mut self, was: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let field = cx.new(|cx| {
            let mut state = InputState::new(window, cx).placeholder("git remote");
            state.set_value(was.clone(), window, cx);
            state
        });
        self._subscriptions.push(cx.subscribe_in(&field, window, |this, _, event: &InputEvent, _, cx| match event {
            InputEvent::PressEnter { .. } => this.save(cx),
            InputEvent::Change => {
                this.error = None;
                cx.notify();
            }
            _ => {}
        }));
        self.remote = Some((was, field));
        self
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    #[cfg(test)]
    pub fn name_selection(&self, cx: &App) -> std::ops::Range<usize> {
        self.name.read(cx).selected_range()
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let name = self.name.read(cx).value().trim().to_owned();
        if name.is_empty() && self.kind != EditKind::Terminal {
            self.error = Some(match self.kind {
                EditKind::Task => "A task needs a title".to_owned(),
                kind => format!("A {} needs a name", kind.word()),
            });
            return cx.notify();
        }
        // A tag still being typed counts, as if Enter had committed it.
        let pending = self.tags.read(cx).pending().to_owned();
        let mut tags = tag_input::Tags::new(self.tags.read(cx).tags().to_vec());
        if let Err(e) = tags.commit(&pending) {
            self.error = Some(e);
            return cx.notify();
        }
        let remote = match &self.remote {
            Some((was, field)) => {
                let now = field.read(cx).value().trim().to_owned();
                if now.is_empty() {
                    self.error = Some("A session needs a remote to clone".into());
                    return cx.notify();
                }
                (now != *was).then_some(now)
            }
            None => None,
        };
        let name = (name != self.name_was).then_some(name);
        cx.emit(ItemEditEvent::Save(Saved { name, tags: diff(&self.tags_were, &tags.list), remote }));
    }
}

/// A one-line field in the dialog's look, its border the accent while it has focus.
fn field(input: &Entity<InputState>, focused: bool) -> Div {
    div()
        .flex()
        .items_center()
        .h(z(36.0))
        .px(z(10.0))
        .rounded(z(9.0))
        .border_1()
        .border_color(if focused { c("accent") } else { c("input") })
        .bg(c("background"))
        .text_size(z(12.8))
        .child(div().flex_1().min_w_0().child(Input::new(input)))
}

fn label(text: &'static str) -> Div {
    div().pt(z(16.0)).pb(z(7.0)).text_size(z(11.5)).text_color(c("dim")).child(text)
}

fn button(id: &'static str, text: &'static str, primary: bool) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .h(z(32.0))
        .px(z(14.0))
        .rounded(z(8.0))
        .border_1()
        .border_color(if primary { c("solid") } else { c("input") })
        .bg(if primary { c("solid") } else { c("raised") })
        .text_color(if primary { c("solid_foreground") } else { c("foreground") })
        .text_size(z(12.5))
        .font_weight(FontWeight::MEDIUM)
        .cursor_pointer()
        .hover(|s| s.opacity(0.88))
        .child(text)
}

impl Render for ItemEdit {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.name.update(cx, |s, _| s.set_editor_style(crate::ui::input_style()));
        if !self.focus.contains_focused(window, cx) {
            // Selected after the focus, which puts the caret back at the end.
            self.name.update(cx, |s, cx| {
                s.focus(window, cx);
                s.select_all(window, cx);
            });
        }
        let name_focused = self.name.read(cx).focus_handle(cx).is_focused(window);
        let remote = self.remote.as_ref().map(|(_, input)| {
            input.update(cx, |s, _| s.set_editor_style(crate::ui::input_style()));
            field(input, input.read(cx).focus_handle(cx).is_focused(window))
        });
        let title = format!("Edit {}", self.kind.word());
        let panel = div()
            .id("session-edit-panel")
            .track_focus(&self.focus)
            .flex()
            .flex_col()
            .w(z(380.0))
            .p(z(18.0))
            .rounded(z(8.0))
            .border_1()
            .border_color(c("border"))
            .bg(c("popover"))
            .text_color(c("foreground"))
            .shadow_lg()
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex()
                    .items_center()
                    .child(div().flex_1().text_size(z(15.0)).font_weight(FontWeight::SEMIBOLD).child(title))
                    .child(div().text_size(z(11.0)).text_color(c("dim")).child("Esc")),
            )
            .child(label(if self.kind == EditKind::Task { "Title" } else { "Name" }))
            .child(field(&self.name, name_focused))
            .when_some(remote, |d, remote| d.child(label("Remote")).child(remote))
            .child(label("Tags"))
            .child(self.tags.clone())
            .when_some(self.error.clone(), |d, e| d.child(div().pt(z(6.0)).text_size(z(11.5)).text_color(crate::ui::danger()).child(e)))
            .child(
                div()
                    .flex()
                    .pt(z(20.0))
                    .gap(z(8.0))
                    .justify_end()
                    .child(button("session-edit-cancel", "Cancel", false).on_click(cx.listener(|_, _, _, cx| cx.emit(ItemEditEvent::Cancel))))
                    .child(button("session-edit-save", "Save", true).on_click(cx.listener(|this, _, _, cx| this.save(cx)))),
            );
        div()
            .id("session-edit")
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(hsla(0.0, 0.0, 0.0, 0.35))
            .occlude()
            .on_mouse_down(MouseButton::Left, cx.listener(|_, _, _, cx| cx.emit(ItemEditEvent::Cancel)))
            .child(panel)
    }
}

/// The one `session.update` a save makes, or none when nothing changed.
pub fn patch(saved: &Saved) -> Option<serde_json::Value> {
    let mut patch = serde_json::json!({});
    if let Some(name) = &saved.name {
        patch["name"] = serde_json::json!(name);
    }
    if let Some(remote) = &saved.remote {
        patch["remote"] = serde_json::json!(remote);
    }
    let tags = &saved.tags;
    if !tags.is_empty() {
        patch["add_tags"] = serde_json::json!(tags.add);
        patch["remove_tags"] = serde_json::json!(tags.remove);
    }
    (patch.as_object().is_some_and(|o| !o.is_empty())).then_some(patch)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{Saved, patch};
    use crate::session_tags::TagChange;

    #[test]
    fn a_save_is_one_update_with_only_what_changed() {
        let tags = TagChange { add: vec!["ui".into()], remove: vec!["bug".into()] };
        let name = Some("api".to_owned());
        assert_eq!(patch(&Saved { name: name.clone(), tags: tags.clone(), remote: None }), Some(json!({"name": "api", "add_tags": ["ui"], "remove_tags": ["bug"]})));
        assert_eq!(patch(&Saved { name, ..Saved::default() }), Some(json!({"name": "api"})));
        assert_eq!(patch(&Saved { tags, ..Saved::default() }), Some(json!({"add_tags": ["ui"], "remove_tags": ["bug"]})));
        assert_eq!(patch(&Saved { remote: Some("git@host:o/r.git".into()), ..Saved::default() }), Some(json!({"remote": "git@host:o/r.git"})));
        assert_eq!(patch(&Saved::default()), None);
    }
}
