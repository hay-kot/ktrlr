//! Edit session, chat, terminal, task, inbox, folder, workflow, workspace, schedule, run or Drive item: its name and its tags in one
//! dialog (a run and a Drive item have only their tags here: a producer names a run, and Drive's Rename names a file),
//! and the remote of a session whose create failed, so a retry clones another.
//! It is built from the same dialog and fields as New Session, so the two look
//! alike (t-3qbeh2ek). Every taggable kind uses this one dialog, so tags have
//! no second editor. Enter saves and Esc cancels, unless the tag field has a
//! use for them (a tag to commit, a suggestion to close). The window turns the
//! answer into the kind's writes.

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_base::input::{InputEvent, InputState};

use crate::session_tags::{TagChange, diff};
use crate::ui::form::{error_band, form_field, text_field};
use crate::ui::{Button, ButtonKind, Dialog, Icon, TagInput, TagInputEvent, tag_input};

/// What the dialog edits; the kind decides its words and whether a name can be empty.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditKind {
    Session,
    Chat,
    /// An empty name gives the terminal its automatic one back.
    Terminal,
    Task,
    /// An inbox or a folder of the Inbox panel.
    Inbox,
    Folder,
    /// A workflow of the Workflows panel.
    Workflow,
    /// A chat workspace: its tags reach its chats and schedules on a Code page.
    Workspace,
    /// A workspace's schedule, by `<workspace id>#<schedule id>`.
    Schedule,
    /// A run: its title is what its producer made, so the dialog edits only its tags.
    Run,
    /// A Drive document or folder, by `<machine>/drive/<project>/<path>`: Drive's own Rename changes its name, so the dialog edits its tags.
    Drive,
}

impl EditKind {
    fn word(self) -> &'static str {
        match self {
            EditKind::Session => "session",
            EditKind::Chat => "chat",
            EditKind::Terminal => "terminal",
            EditKind::Task => "task",
            EditKind::Inbox => "inbox",
            EditKind::Folder => "folder",
            EditKind::Workflow => "workflow",
            EditKind::Workspace => "workspace",
            EditKind::Schedule => "schedule",
            EditKind::Run => "run",
            EditKind::Drive => "Drive item",
        }
    }

    fn icon(self) -> Icon {
        match self {
            EditKind::Session => Icon::Play,
            EditKind::Chat => Icon::Chat,
            EditKind::Terminal => Icon::Terminal,
            EditKind::Task => Icon::StatusOpen,
            EditKind::Inbox => Icon::Inbox,
            EditKind::Folder => Icon::Folder,
            EditKind::Workflow => Icon::GitBranch,
            EditKind::Workspace => Icon::Chat,
            EditKind::Schedule => Icon::Clock,
            EditKind::Run => Icon::Play,
            EditKind::Drive => Icon::Document,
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
    /// A kind whose name this dialog does not change, so it shows only the tags.
    fn tags_only(&self) -> bool {
        matches!(self.kind, EditKind::Run | EditKind::Drive)
    }

    /// `placeholder` is what the name field shows when empty: a terminal's automatic name.
    pub fn new(
        id: impl Into<String>,
        kind: EditKind,
        name: String,
        placeholder: Option<String>,
        tags: Vec<String>,
        known: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let placeholder = placeholder.unwrap_or_else(|| match kind {
            EditKind::Task => "Title".to_owned(),
            kind => format!(
                "{}{} name",
                kind.word()[..1].to_uppercase(),
                &kind.word()[1..]
            ),
        });
        let name_input = cx.new(|cx| {
            let mut state = InputState::new(window, cx).placeholder(placeholder);
            state.set_value(name.clone(), window, cx);
            state
        });
        let tag_field = cx.new(|cx| TagInput::new(tags.clone(), known, "Add a tag", window, cx));
        let mut subscriptions =
            vec![
                cx.subscribe_in(&name_input, window, |this, _, event: &InputEvent, _, cx| {
                    match event {
                        InputEvent::PressEnter { .. } => this.save(cx),
                        InputEvent::Change => {
                            this.error = None;
                            cx.notify();
                        }
                        _ => {}
                    }
                }),
                cx.subscribe(
                    &tag_field,
                    |this, _, event: &TagInputEvent, cx| match event {
                        TagInputEvent::Submit => this.save(cx),
                        TagInputEvent::Cancel => cx.emit(ItemEditEvent::Cancel),
                        TagInputEvent::Change(_) => cx.notify(),
                    },
                ),
            ];
        let weak = cx.entity().downgrade();
        // Esc anywhere outside the tag field closes; the tag field answers its own keys.
        subscriptions.push(cx.intercept_keystrokes(move |event, window, cx| {
            let k = &event.keystroke;
            if k.key != "escape" || k.modifiers.modified() {
                return;
            }
            let Some(this) = weak.upgrade() else { return };
            if this
                .read(cx)
                .tags
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
            {
                return;
            }
            this.update(cx, |_, cx| cx.emit(ItemEditEvent::Cancel));
            cx.stop_propagation();
        }));
        ItemEdit {
            id: id.into(),
            kind,
            name_was: name,
            tags_were: tags,
            name: name_input,
            tags: tag_field,
            remote: None,
            error: None,
            focus: cx.focus_handle(),
            _subscriptions: subscriptions,
        }
    }

    /// Adds the Remote field, holding `was`: only for a session whose create failed (`session.update` refuses any other).
    pub fn with_remote(mut self, was: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let field = cx.new(|cx| {
            let mut state = InputState::new(window, cx).placeholder("git remote");
            state.set_value(was.clone(), window, cx);
            state
        });
        self._subscriptions.push(cx.subscribe_in(
            &field,
            window,
            |this, _, event: &InputEvent, _, cx| match event {
                InputEvent::PressEnter { .. } => this.save(cx),
                InputEvent::Change => {
                    this.error = None;
                    cx.notify();
                }
                _ => {}
            },
        ));
        self.remote = Some((was, field));
        self
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    #[cfg(test)]
    pub fn name_value(&self, cx: &App) -> String {
        self.name.read(cx).value().to_string()
    }

    #[cfg(test)]
    pub fn tag_values(&self, cx: &App) -> Vec<String> {
        self.tags.read(cx).tags().to_vec()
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
        let mut tags = tag_input::Tags::new(self.tags.read(cx).tags().to_vec());
        let pending = self.tags.read(cx).pending().to_owned();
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
        let tags = diff(&self.tags_were, &tags.list);
        cx.emit(ItemEditEvent::Save(Saved { name, tags, remote }));
    }
}

impl Render for ItemEdit {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.name
            .update(cx, |s, _| s.set_editor_style(crate::ui::input_style()));
        if !self.focus.contains_focused(window, cx) {
            if self.tags_only() {
                let tags = self.tags.read(cx).focus_handle(cx);
                window.focus(&tags, cx);
            } else {
                // Selected after the focus, which puts the caret back at the end.
                self.name.update(cx, |s, cx| {
                    s.focus(window, cx);
                    s.select_all(window, cx);
                });
            }
        }
        let name_focused = self.name.read(cx).focus_handle(cx).is_focused(window);
        let remote = self.remote.as_ref().map(|(_, input)| {
            input.update(cx, |s, _| s.set_editor_style(crate::ui::input_style()));
            text_field(
                "Remote",
                false,
                input,
                input.read(cx).focus_handle(cx).is_focused(window),
            )
        });
        let weak = cx.entity().downgrade();
        div()
            .id("session-edit")
            .absolute()
            .inset_0()
            .track_focus(&self.focus)
            .child(
                Dialog::new(
                    "session-edit-panel",
                    format!("Edit {}", self.kind.word()),
                    self.kind.icon(),
                )
                .when(!self.tags_only(), |d| {
                    d.child(text_field(
                        if self.kind == EditKind::Task {
                            "Title"
                        } else {
                            "Name"
                        },
                        false,
                        &self.name,
                        name_focused,
                    ))
                })
                .when_some(remote, |d, remote| d.child(remote))
                .child(form_field("Tags", false, self.tags.clone()))
                .error(self.error.clone().map(|e| error_band(e, None)))
                .actions(
                    Button::new("session-edit-cancel", "Cancel", ButtonKind::Secondary)
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(ItemEditEvent::Cancel))),
                    Button::new("session-edit-save", "Save", ButtonKind::Primary)
                        .kbd("\u{21b5}")
                        .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
                )
                .on_dismiss(move |_, cx| {
                    weak.update(cx, |_, cx| cx.emit(ItemEditEvent::Cancel)).ok();
                }),
            )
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

/// The daemon writes a save of an inbox, a folder, a workflow, a workspace or a schedule makes, in order. The name goes to the
/// op of the kind and the tags to `tag.edit`. A schedule's name is the caller's to write: it rewrites its workspace's schedules list.
pub fn record_writes(
    kind: EditKind,
    id: &str,
    saved: &Saved,
) -> Vec<(&'static str, serde_json::Value)> {
    let mut writes = Vec::new();
    if let Some(name) = saved
        .name
        .as_ref()
        .filter(|_| !matches!(kind, EditKind::Schedule | EditKind::Run | EditKind::Drive))
    {
        writes.push(match kind {
            EditKind::Folder => (
                "inbox_folder.update",
                serde_json::json!({ "folder": id, "name": name }),
            ),
            EditKind::Workflow => (
                "workflow.rename",
                serde_json::json!({ "workflow": id, "title": name }),
            ),
            EditKind::Workspace => (
                "workspace.update",
                serde_json::json!({ "workspace": id, "name": name }),
            ),
            _ => (
                "inbox.update",
                serde_json::json!({ "inbox": id, "title": name }),
            ),
        });
    }
    let wire_kind = match kind {
        EditKind::Inbox => Some("inbox"),
        EditKind::Folder => Some("folder"),
        EditKind::Workflow => Some("workflow"),
        EditKind::Workspace => Some("workspace"),
        EditKind::Schedule => Some("schedule"),
        EditKind::Run => Some("run"),
        EditKind::Drive => Some("drive"),
        _ => None,
    };
    if let (Some(wire_kind), false) = (wire_kind, saved.tags.is_empty()) {
        writes.push(("tag.edit", serde_json::json!({ "kind": wire_kind, "id": id, "add": saved.tags.add, "remove": saved.tags.remove })));
    }
    writes
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{EditKind, Saved, patch, record_writes};
    use crate::session_tags::TagChange;

    #[test]
    fn a_save_is_one_update_with_only_what_changed() {
        let tags = TagChange {
            add: vec!["ui".into()],
            remove: vec!["bug".into()],
        };
        let name = Some("api".to_owned());
        assert_eq!(
            patch(&Saved {
                name: name.clone(),
                tags: tags.clone(),
                remote: None
            }),
            Some(json!({"name": "api", "add_tags": ["ui"], "remove_tags": ["bug"]}))
        );
        assert_eq!(
            patch(&Saved {
                name,
                ..Saved::default()
            }),
            Some(json!({"name": "api"}))
        );
        assert_eq!(
            patch(&Saved {
                tags,
                ..Saved::default()
            }),
            Some(json!({"add_tags": ["ui"], "remove_tags": ["bug"]}))
        );
        assert_eq!(
            patch(&Saved {
                remote: Some("git@host:o/r.git".into()),
                ..Saved::default()
            }),
            Some(json!({"remote": "git@host:o/r.git"}))
        );
        assert_eq!(patch(&Saved::default()), None);
    }

    #[test]
    fn a_record_save_sends_the_name_to_its_kinds_op_and_the_tags_to_tag_edit() {
        let tags = TagChange {
            add: vec!["ui".into()],
            remove: vec!["bug".into()],
        };
        let saved = Saved {
            name: Some("Docs".into()),
            tags: tags.clone(),
            remote: None,
        };
        let tag_edit = |kind: &str, id: &str| {
            (
                "tag.edit",
                json!({ "kind": kind, "id": id, "add": ["ui"], "remove": ["bug"] }),
            )
        };
        assert_eq!(
            record_writes(EditKind::Inbox, "box/in-1", &saved),
            [
                (
                    "inbox.update",
                    json!({ "inbox": "box/in-1", "title": "Docs" })
                ),
                tag_edit("inbox", "box/in-1")
            ]
        );
        assert_eq!(
            record_writes(EditKind::Folder, "local/fo-1", &saved),
            [
                (
                    "inbox_folder.update",
                    json!({ "folder": "local/fo-1", "name": "Docs" })
                ),
                tag_edit("folder", "local/fo-1")
            ]
        );
        assert_eq!(
            record_writes(EditKind::Workflow, "local/wf-1", &saved),
            [
                (
                    "workflow.rename",
                    json!({ "workflow": "local/wf-1", "title": "Docs" })
                ),
                tag_edit("workflow", "local/wf-1")
            ]
        );
        assert_eq!(
            record_writes(
                EditKind::Inbox,
                "local/in-1",
                &Saved {
                    tags,
                    ..Saved::default()
                }
            ),
            [tag_edit("inbox", "local/in-1")],
            "a tag-only save sends no rename"
        );
        assert!(
            record_writes(EditKind::Folder, "local/fo-1", &Saved::default()).is_empty(),
            "nothing changed, nothing sent"
        );
        assert_eq!(
            record_writes(EditKind::Workspace, "box/workspace/ops", &saved),
            [
                (
                    "workspace.update",
                    json!({ "workspace": "box/workspace/ops", "name": "Docs" })
                ),
                tag_edit("workspace", "box/workspace/ops")
            ]
        );
        assert_eq!(
            record_writes(EditKind::Schedule, "box/workspace/ops#daily", &saved),
            [tag_edit("schedule", "box/workspace/ops#daily")]
        );
        assert_eq!(
            record_writes(EditKind::Run, "box/r-1", &saved),
            [tag_edit("run", "box/r-1")],
            "a run has no name to write"
        );
        assert_eq!(
            record_writes(EditKind::Drive, "box/drive/shared/a.md", &saved),
            [tag_edit("drive", "box/drive/shared/a.md")],
            "Drive's Rename names a file"
        );
    }
}
