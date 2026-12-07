//! A field of tags: each tag a chip inside the box, then a text input for the
//! next one. Enter, a comma or Tab commits what is typed; Backspace on an
//! empty input selects the last chip and a second press removes it; the
//! arrows move between chips; a chip's x removes it. Suggestions come from the
//! tags already on sessions, chats and tasks. A paste of `a, b c` adds three.
//!
//! The rules are the daemon's (`ktrlr_kernel::tags::validate`): trimmed, at
//! most 40 characters, no comma or control character, compared without case,
//! the first spelling kept. The daemon stays the judge; this only says so early.

use crate::ui::tokens;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_base::input::{Input, InputEvent, InputState};

use crate::settings::{color as c, z};
use crate::ui::{Icon, Tone, chip, icon};

pub const MAX_TAG_LENGTH: usize = 40;
const SUGGESTIONS: usize = 6;

fn same(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

/// `tag` trimmed, or why the daemon would refuse it.
pub fn check_tag(tag: &str) -> Result<String, String> {
    let tag = tag.trim();
    let length = tag.chars().count();
    if length > MAX_TAG_LENGTH {
        return Err(format!(
            "A tag is at most {MAX_TAG_LENGTH} characters; this one has {length}"
        ));
    }
    if tag.contains(',') || tag.chars().any(char::is_control) {
        return Err("A tag can't hold a comma".into());
    }
    Ok(tag.to_owned())
}

/// The tags in the field, without the view: what the keys and a paste do to them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tags {
    pub list: Vec<String>,
}

impl Tags {
    pub fn new(list: Vec<String>) -> Self {
        let mut tags = Tags::default();
        for tag in list {
            let _ = tags.commit(&tag);
        }
        tags
    }

    pub fn has(&self, tag: &str) -> bool {
        self.list.iter().any(|t| same(t, tag))
    }

    /// Adds `text` as a tag. Empty text and a tag already there change nothing.
    pub fn commit(&mut self, text: &str) -> Result<(), String> {
        let tag = check_tag(text)?;
        if !tag.is_empty() && !self.has(&tag) {
            self.list.push(tag);
        }
        Ok(())
    }

    /// Pasted text: every word, split at commas and spaces. Nothing is added when one is invalid.
    pub fn paste(&mut self, text: &str) -> Result<(), String> {
        let words: Vec<&str> = text
            .split(|ch: char| ch == ',' || ch.is_whitespace())
            .filter(|w| !w.is_empty())
            .collect();
        for word in &words {
            check_tag(word)?;
        }
        for word in words {
            self.commit(word)?;
        }
        Ok(())
    }

    pub fn remove(&mut self, index: usize) {
        if index < self.list.len() {
            self.list.remove(index);
        }
    }

    /// Up to six of `known` for `query`: those that start with it first, then those that hold it.
    /// Tags already in the field are left out, and a tag known in two spellings shows the first.
    pub fn suggestions(&self, query: &str, known: &[String]) -> Vec<String> {
        let query = query.trim().to_lowercase();
        if query.is_empty() {
            return Vec::new();
        }
        let mut unique: Vec<&String> = Vec::new();
        for tag in known {
            if !self.has(tag) && !unique.iter().any(|t| same(t, tag)) {
                unique.push(tag);
            }
        }
        let (mut starts, mut holds): (Vec<&String>, Vec<&String>) = (Vec::new(), Vec::new());
        for tag in unique {
            let lower = tag.to_lowercase();
            if lower == query {
                continue;
            } else if lower.starts_with(&query) {
                starts.push(tag);
            } else if lower.contains(&query) {
                holds.push(tag);
            }
        }
        starts
            .into_iter()
            .chain(holds)
            .take(SUGGESTIONS)
            .cloned()
            .collect()
    }
}

/// The tags on the sessions, chats, tasks, inboxes, folders and workflows the daemon has sent, every machine's.
pub fn known_tags() -> Vec<String> {
    let of = |item: &serde_json::Value| crate::session_tags::tags_of(&item["tags"]);
    let mut known: Vec<String> =
        crate::daemon::with_sessions(|d| d.items.values().flat_map(of).collect());
    known.extend(crate::daemon::with_tasks(|t| {
        t.items.values().flat_map(of).collect::<Vec<_>>()
    }));
    known.extend(crate::daemon::with_inbox_tags(<[String]>::to_vec));
    known.extend(crate::daemon::with_workflow_tags(<[String]>::to_vec));
    known.extend(crate::daemon::with_workspaces(|w| {
        w.items
            .values()
            .flat_map(|row| {
                of(row).into_iter().chain(
                    row["schedules"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .flat_map(of),
                )
            })
            .collect::<Vec<_>>()
    }));
    known
}

#[derive(Clone, Debug, PartialEq)]
pub enum TagInputEvent {
    /// The tags changed.
    Change(Vec<String>),
    /// Enter with nothing typed and no suggestion picked: the owner's to take (save a dialog).
    Submit,
    /// Esc with no suggestions open: the owner's to take (close a dialog).
    Cancel,
}

pub struct TagInput {
    tags: Tags,
    known: Vec<String>,
    input: Entity<InputState>,
    /// A chip the keys picked: Backspace or Delete removes it.
    picked: Option<usize>,
    /// The suggestion Enter or Tab takes.
    highlighted: Option<usize>,
    error: Option<String>,
    typed: String,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<TagInputEvent> for TagInput {}

impl TagInput {
    pub fn new(
        tags: Vec<String>,
        known: Vec<String>,
        placeholder: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder.to_owned()));
        let changes = cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| {
            if let InputEvent::Change = event {
                this.typed_changed(window, cx);
            }
        });
        let weak = cx.entity().downgrade();
        // Inputs take Enter, Tab, Esc and the arrows as their own actions, so
        // the keys are read here first, while this field has the keyboard.
        let keys = cx.intercept_keystrokes(move |event, window, cx| {
            let Some(this) = weak.upgrade() else { return };
            if !this
                .read(cx)
                .input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
            {
                return;
            }
            let k = &event.keystroke;
            if k.modifiers.modified() && !k.modifiers.shift {
                return;
            }
            if this.update(cx, |this, cx| this.key(k.key.as_str(), window, cx)) {
                cx.stop_propagation();
            }
        });
        TagInput {
            tags: Tags::new(tags),
            known,
            input,
            picked: None,
            highlighted: None,
            error: None,
            typed: String::new(),
            _subscriptions: vec![changes, keys],
        }
    }

    pub fn tags(&self) -> &[String] {
        &self.tags.list
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |s, cx| s.focus(window, cx));
    }

    pub fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.input.read(cx).focus_handle(cx).clone()
    }

    /// What is typed and not yet a tag, so an owner can commit it on save.
    pub fn pending(&self) -> &str {
        self.typed.trim()
    }

    fn suggestions(&self) -> Vec<String> {
        self.tags.suggestions(&self.typed, &self.known)
    }

    fn set_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.typed = text.to_owned();
        self.input
            .update(cx, |s, cx| s.set_value(text.to_owned(), window, cx));
    }

    fn changed(&mut self, cx: &mut Context<Self>) {
        self.highlighted = None;
        cx.emit(TagInputEvent::Change(self.tags.list.clone()));
        cx.notify();
    }

    fn commit(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        match self.tags.commit(text) {
            Ok(()) => {
                self.error = None;
                self.set_text("", window, cx);
                self.changed(cx);
                true
            }
            Err(e) => {
                self.error = Some(e);
                cx.notify();
                false
            }
        }
    }

    fn typed_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = self.input.read(cx).value().to_string();
        let grew = now
            .chars()
            .count()
            .saturating_sub(self.typed.chars().count());
        self.typed = now.clone();
        self.picked = None;
        self.highlighted = None;
        self.error = check_tag(&now).err().filter(|_| !now.contains(','));
        if grew > 1 && now.contains(|ch: char| ch == ',' || ch.is_whitespace()) {
            match self.tags.paste(&now) {
                Ok(()) => {
                    self.error = None;
                    self.set_text("", window, cx);
                    self.changed(cx);
                }
                Err(e) => self.error = Some(e),
            }
        } else if let Some(before) = now.strip_suffix(',') {
            let before = before.to_owned();
            if before.trim().is_empty() {
                self.set_text("", window, cx);
            } else {
                self.commit(&before, window, cx);
            }
        }
        cx.notify();
    }

    fn remove(&mut self, index: usize, cx: &mut Context<Self>) {
        self.tags.remove(index);
        self.picked = None;
        self.changed(cx);
    }

    /// One key while the field has the keyboard. True when it used it.
    fn key(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let empty = self.typed.is_empty();
        let suggestions = self.suggestions();
        match key {
            "enter" | "tab" => {
                if let Some(pick) = self.highlighted.and_then(|i| suggestions.get(i)).cloned() {
                    self.commit(&pick, window, cx);
                    true
                } else if !self.typed.trim().is_empty() {
                    let typed = self.typed.clone();
                    self.commit(&typed, window, cx);
                    true
                } else if key == "enter" {
                    cx.emit(TagInputEvent::Submit);
                    true
                } else {
                    false
                }
            }
            "down" | "up" if !suggestions.is_empty() => {
                let last = suggestions.len() - 1;
                self.highlighted = Some(match (key == "down", self.highlighted) {
                    (true, None) => 0,
                    (true, Some(i)) => (i + 1).min(last),
                    (false, None) => last,
                    (false, Some(i)) => i.saturating_sub(1),
                });
                cx.notify();
                true
            }
            "escape" => {
                if self.highlighted.is_some() || self.picked.is_some() {
                    self.highlighted = None;
                    self.picked = None;
                    cx.notify();
                } else {
                    cx.emit(TagInputEvent::Cancel);
                }
                true
            }
            "backspace" | "delete" if empty && !self.tags.list.is_empty() => {
                match self.picked {
                    Some(i) => self.remove(i, cx),
                    None if key == "backspace" => {
                        self.picked = Some(self.tags.list.len() - 1);
                        cx.notify();
                    }
                    None => return false,
                }
                true
            }
            "left" if empty && !self.tags.list.is_empty() => {
                self.picked = Some(
                    self.picked
                        .map_or(self.tags.list.len() - 1, |i| i.saturating_sub(1)),
                );
                cx.notify();
                true
            }
            "right" if self.picked.is_some() => {
                self.picked = self
                    .picked
                    .map(|i| i + 1)
                    .filter(|&i| i < self.tags.list.len());
                cx.notify();
                true
            }
            _ => false,
        }
    }
}

impl Render for TagInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.input
            .update(cx, |s, _| s.set_editor_style(crate::ui::input_style()));
        let focused = self
            .input
            .read(cx)
            .focus_handle(cx)
            .contains_focused(window, cx);
        let suggestions = if focused {
            self.suggestions()
        } else {
            Vec::new()
        };
        let chips = self.tags.list.iter().enumerate().map(|(i, tag)| {
            let picked = self.picked == Some(i);
            chip(tag.clone(), None, Tone::Neutral)
                .id(("tag-chip", i))
                .pr(z(3.0))
                .when(picked, |d| d.border_1().border_color(c("focus")))
                .child(
                    div()
                        .id(("tag-chip-x", i))
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(z(14.0))
                        .rounded(z(tokens::radius::SM))
                        .cursor_pointer()
                        .hover(|s| s.bg(c("hover")))
                        .on_click(cx.listener(move |this, _, _, cx| this.remove(i, cx)))
                        .child(icon(Icon::Close, 9.0, c("muted"))),
                )
        });
        let list = (!suggestions.is_empty()).then(|| {
            deferred(
                anchored().snap_to_window_with_margin(px(8.0)).child(
                    div()
                        .id("tag-suggestions")
                        .mt(z(4.0))
                        .min_w(z(180.0))
                        .p(z(4.0))
                        .rounded(z(tokens::radius::LG))
                        .border_1()
                        .border_color(c("border"))
                        .bg(c("popover"))
                        .shadow_lg()
                        .occlude()
                        .children(suggestions.iter().enumerate().map(|(i, tag)| {
                            let tag = tag.clone();
                            div()
                                .id(("tag-suggestion", i))
                                .px(z(8.0))
                                .py(z(4.0))
                                .rounded(z(tokens::radius::CONTROL_SM))
                                .text_size(z(tokens::text::BODY))
                                .cursor_pointer()
                                .when(self.highlighted == Some(i), |d| d.bg(c("selected")))
                                .hover(|s| s.bg(c("hover")))
                                .on_click(cx.listener({
                                    let tag = tag.clone();
                                    move |this, _, window, cx| {
                                        this.commit(&tag, window, cx);
                                        this.focus(window, cx);
                                    }
                                }))
                                .child(tag)
                        })),
                ),
            )
            // Above a dialog, which the field often sits in.
            .with_priority(super::select::POPOVER_PRIORITY)
        });
        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .id("tag-input")
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(z(4.0))
                    .min_h(z(40.0))
                    .px(z(8.0))
                    .py(z(5.0))
                    .rounded(z(tokens::radius::XL))
                    .border_1()
                    .border_color(crate::ui::form::ring(focused))
                    .bg(c("canvas"))
                    .text_size(z(tokens::text::FIELD))
                    .cursor_text()
                    .on_click(cx.listener(|this, _, window, cx| this.focus(window, cx)))
                    .children(chips)
                    .child(
                        div()
                            .flex_1()
                            .min_w(z(80.0))
                            .px(z(4.0))
                            .child(Input::new(&self.input)),
                    ),
            )
            .child(div().h_0().children(list))
            .when_some(self.error.clone(), |d, e| {
                d.child(
                    div()
                        .pt(z(6.0))
                        .text_size(z(tokens::text::DETAIL))
                        .text_color(crate::ui::danger())
                        .child(e),
                )
            })
    }
}

/// The field for a mod (`TagInput.new(id, { tags, placeholder, shared })`): its
/// state lives with the element's id, and every change goes to `shared(key)`.
#[derive(IntoElement)]
pub struct ModTagInput {
    pub id: SharedString,
    pub tags: Vec<String>,
    pub placeholder: String,
    pub shared: Option<String>,
}

impl RenderOnce for ModTagInput {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let shared = self.shared.clone();
        let (tags, placeholder) = (self.tags, self.placeholder);
        let field = window.use_keyed_state(self.id.clone(), cx, move |window, cx| {
            let field = TagInput::new(tags, known_tags(), &placeholder, window, cx);
            cx.subscribe_self(move |_, event: &TagInputEvent, _| {
                if let (TagInputEvent::Change(tags), Some(key)) = (event, &shared) {
                    crate::mods::set_shared(key.clone(), serde_json::json!(tags));
                }
            })
            .detach();
            field
        });
        div().id(self.id).w_full().child(field)
    }
}

#[cfg(test)]
mod tests {
    use super::Tags;

    fn tags(list: &[&str]) -> Tags {
        Tags::new(list.iter().map(|t| (*t).to_owned()).collect())
    }

    #[test]
    fn a_commit_trims_skips_repeats_and_refuses_what_the_daemon_refuses() {
        let mut t = tags(&["Bug"]);
        t.commit("  ui ").unwrap();
        t.commit("bug").unwrap();
        t.commit("   ").unwrap();
        assert_eq!(
            t.list,
            ["Bug", "ui"],
            "trimmed, the first spelling kept, nothing for blank"
        );
        assert!(t.commit(&"x".repeat(41)).unwrap_err().contains("40"));
        assert!(t.commit("a,b").is_err());
        t.commit(&"x".repeat(40)).unwrap();
        assert_eq!(t.list.len(), 3);
    }

    #[test]
    fn a_paste_splits_at_commas_and_spaces_and_adds_nothing_when_one_is_invalid() {
        let mut t = tags(&["a"]);
        t.paste("a, b c,,d\tE").unwrap();
        assert_eq!(t.list, ["a", "b", "c", "d", "E"]);
        let before = t.clone();
        assert!(t.paste(&format!("f {}", "y".repeat(41))).is_err());
        assert_eq!(t, before, "all or nothing");
    }

    #[test]
    fn remove_takes_one_chip_and_ignores_a_stale_index() {
        let mut t = tags(&["a", "b", "c"]);
        t.remove(1);
        t.remove(9);
        assert_eq!(t.list, ["a", "c"]);
    }

    #[test]
    fn suggestions_start_with_the_query_first_and_skip_tags_already_there() {
        let known: Vec<String> = [
            "release", "UI", "ui", "bug", "build", "debug", "rebuild", "bug",
        ]
        .iter()
        .map(|t| (*t).to_owned())
        .collect();
        let t = tags(&["release"]);
        assert_eq!(
            t.suggestions("bu", &known),
            ["bug", "build", "debug", "rebuild"],
            "prefix first, then contains, no repeats"
        );
        assert_eq!(
            t.suggestions("U", &known),
            ["UI", "bug", "build", "debug", "rebuild"],
            "case-insensitive, the first spelling"
        );
        assert!(
            t.suggestions("rel", &known).is_empty(),
            "release is in the field already"
        );
        assert!(t.suggestions("", &known).is_empty());
        assert!(
            t.suggestions("bug", &known).iter().all(|s| s != "bug"),
            "what is typed already is no suggestion"
        );
    }
}
