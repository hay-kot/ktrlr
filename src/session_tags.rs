//! The tag editor for a session: one text field of comma-separated tags on
//! the shared dialog widgets. Cancel is on the left, Save on the right, Enter
//! saves and Esc cancels. The window turns the answer into a `session.update`.

use gpui::*;
use gpui_base::input::InputState;

use crate::settings::z;
use crate::ui::form::text_field;
use crate::ui::{Button, ButtonKind, Dialog, Icon};

#[derive(Debug, PartialEq)]
pub enum SessionTagsEvent {
    Cancel,
    Save(TagChange),
}

/// What saving changes: the tags to add, then the tags to remove.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TagChange {
    pub add: Vec<String>,
    pub remove: Vec<String>,
}

impl TagChange {
    pub fn is_empty(&self) -> bool {
        self.add.is_empty() && self.remove.is_empty()
    }
}

pub struct SessionTags {
    session: String,
    current: Vec<String>,
    input: Entity<InputState>,
    focus: FocusHandle,
    _keys: Subscription,
}

impl EventEmitter<SessionTagsEvent> for SessionTags {}

impl SessionTags {
    pub fn new(session: impl Into<String>, current: Vec<String>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let text = current.join(", ");
        let input = cx.new(|cx| {
            let mut state = InputState::new(window, cx).placeholder("bug, ui, release");
            state.set_value(text, window, cx);
            state
        });
        let weak = cx.entity().downgrade();
        // The window's other key handlers must not see Esc or Enter while this is open.
        let keys = cx.intercept_keystrokes(move |event, _, cx| {
            let k = &event.keystroke;
            let answer = match (k.key.as_str(), k.modifiers.modified()) {
                ("escape", false) => Some(true),
                ("enter", false) => Some(false),
                _ => None,
            };
            if let Some(cancel) = answer {
                weak.update(cx, |this, cx| if cancel { cx.emit(SessionTagsEvent::Cancel) } else { this.save(cx) }).ok();
                cx.stop_propagation();
            }
        });
        SessionTags { session: session.into(), current, input, focus: cx.focus_handle(), _keys: keys }
    }

    pub fn session(&self) -> &str {
        &self.session
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let typed = parse_tags(self.input.read(cx).value().as_ref());
        cx.emit(SessionTagsEvent::Save(diff(&self.current, &typed)));
    }
}

impl Render for SessionTags {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let input_focus = self.input.read(cx).focus_handle(cx);
        if !self.focus.contains_focused(window, cx) {
            self.input.update(cx, |s, cx| s.focus(window, cx));
        }
        self.input.update(cx, |s, _| s.set_editor_style(crate::ui::input_style()));
        let weak = cx.entity().downgrade();
        div().id("session-tags").absolute().inset_0().track_focus(&self.focus).child(
            Dialog::new("session-tags-panel", "Tags", Icon::Tag)
                .child(div().px(z(20.0)).pb(z(4.0)).child(text_field("Comma-separated tags", false, &self.input, input_focus.is_focused(window))))
                .actions(
                    Button::new("session-tags-cancel", "Cancel", ButtonKind::Secondary).on_click(cx.listener(|_, _, _, cx| cx.emit(SessionTagsEvent::Cancel))),
                    Button::new("session-tags-save", "Save", ButtonKind::Primary).kbd("\u{21b5}").grow().on_click(cx.listener(|this, _, _, cx| this.save(cx))),
                )
                .on_dismiss(move |_, cx| {
                    weak.update(cx, |_, cx| cx.emit(SessionTagsEvent::Cancel)).ok();
                }),
        )
    }
}

/// The tags typed in the field: split at commas, trimmed, empty ones and case-insensitive repeats dropped.
pub fn parse_tags(text: &str) -> Vec<String> {
    let mut tags: Vec<String> = Vec::new();
    for tag in text.split(',').map(str::trim).filter(|t| !t.is_empty()) {
        if !tags.iter().any(|t| t.to_lowercase() == tag.to_lowercase()) {
            tags.push(tag.to_owned());
        }
    }
    tags
}

/// What turns `current` into `typed`. A tag that differs only in case is the same tag, so it is kept as it is.
pub fn diff(current: &[String], typed: &[String]) -> TagChange {
    let has = |list: &[String], tag: &str| list.iter().any(|t| t.to_lowercase() == tag.to_lowercase());
    TagChange {
        add: typed.iter().filter(|t| !has(current, t)).cloned().collect(),
        remove: current.iter().filter(|t| !has(typed, t)).cloned().collect(),
    }
}

/// The tags in a session record's `tags` field.
pub fn tags_of(value: &serde_json::Value) -> Vec<String> {
    value.as_array().into_iter().flatten().filter_map(|t| t.as_str().map(str::to_owned)).collect()
}

/// How a session row's tag glyph looks: faded with no tooltip when the session has no tags.
#[derive(Debug, PartialEq, Eq)]
pub struct TagMark {
    pub shown: bool,
    pub tooltip: Option<String>,
}

pub fn tag_mark(tags: &[String]) -> TagMark {
    if tags.is_empty() {
        return TagMark { shown: false, tooltip: None };
    }
    TagMark { shown: true, tooltip: Some(format!("Tags: {}", tags.join(", "))) }
}

#[cfg(test)]
mod tests {
    use super::{TagChange, TagMark, diff, parse_tags, tag_mark, tags_of};

    fn v(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn typed_text_is_split_trimmed_and_deduplicated_ignoring_case() {
        assert_eq!(parse_tags(" Bug ,ui,, bug ,"), v(&["Bug", "ui"]));
        assert!(parse_tags("  ").is_empty());
    }

    #[test]
    fn saving_adds_new_tags_removes_missing_ones_and_leaves_a_recased_one() {
        assert_eq!(diff(&v(&["Bug", "ui"]), &v(&["bug", "release"])), TagChange { add: v(&["release"]), remove: v(&["ui"]) });
        assert!(diff(&v(&["a"]), &v(&["A"])).is_empty());
        assert_eq!(diff(&[], &v(&["a", "b"])), TagChange { add: v(&["a", "b"]), remove: vec![] });
        assert_eq!(diff(&v(&["a"]), &[]), TagChange { add: vec![], remove: v(&["a"]) });
    }

    #[test]
    fn the_glyph_lists_the_tags_and_fades_when_there_are_none() {
        assert_eq!(tag_mark(&v(&["a", "b"])), TagMark { shown: true, tooltip: Some("Tags: a, b".into()) });
        assert_eq!(tag_mark(&[]), TagMark { shown: false, tooltip: None });
    }

    #[test]
    fn a_record_without_tags_has_none() {
        assert!(tags_of(&serde_json::json!({"id": "s"})["tags"]).is_empty());
        assert_eq!(tags_of(&serde_json::json!(["a", "b"])), v(&["a", "b"]));
    }
}
