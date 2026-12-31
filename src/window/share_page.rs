//! The Share page: its two sidebar trees (`sharing::tree`), the window space each share's tabs and splits live in, and what the page says
//! while it shows none. Everything about a share itself is the daemon's.

use super::*;
use crate::settings::z;
use crate::sharing::chat_view::{self, ChatEvent, ChatView};
use crate::sharing::diff::{self as share_diff, SharedDiffSource};
use crate::sharing::documents::{self, DocumentsView};
use crate::sharing::owners::{self, Claim};
use crate::sharing::people::{self, PeopleEvent, PeopleView};
use crate::sharing::tasks::{self, TasksPane};
use crate::sharing::tree::{Part, ShareTree, Side, TreeEvent};
use crate::sharing::{guest_view, layouts};
use crate::ui::section_meter::SectionPart;
use crate::ui::{self, Button, ButtonKind, Icon, Tip, sidebar_icons, tokens};

pub(super) const PAGE: &str = "share";

/// What a tab or pane of a share answers when something else is asked into it.
const ONLY_ITS_OWN: &str = "A share's tabs hold only what the share has. Open this in Code.";

pub(super) struct ShareTrees {
    pub(super) hosting: Entity<ShareTree>,
    joined: Entity<ShareTree>,
    _events: Vec<Subscription>,
}

impl ShareTrees {
    fn of(&self, side: Side) -> &Entity<ShareTree> {
        match side {
            Side::Hosting => &self.hosting,
            Side::Joined => &self.joined,
        }
    }
}

/// The hosted share the page showed when it ended.
pub(super) struct StoppedShare {
    session: String,
    name: String,
}

#[derive(Clone, Debug, PartialEq)]
enum Kind {
    /// `project` is the Drive project whose documents the guests see, while they see any, and `tasks` and `diff` whether they see the
    /// session's tasks and its diff.
    Hosted {
        session: String,
        agent: String,
        project: Option<String>,
        tasks: bool,
        diff: bool,
    },
    Joined {
        agent: String,
    },
}

/// The conversations that run and are not shared yet, as their session, agent and label.
fn shareable() -> Vec<(String, String, String)> {
    let running: Vec<(String, String, String)> = crate::daemon::with_sessions(|d| {
        d.items
            .iter()
            .flat_map(|(id, item)| {
                let name = item["name"].as_str().unwrap_or(id).to_owned();
                let agents = crate::sessions::agents::of(item).iter().filter(|a| crate::sessions::agents::is_running(a) && crate::sessions::agents::in_conversation(a));
                agents.filter_map(|a| a["name"].as_str()).map(|agent| (id.clone(), agent.to_owned(), format!("{name} / {agent}"))).collect::<Vec<_>>()
            })
            .collect()
    });
    crate::daemon::with_shares(|shares| running.into_iter().filter(|(session, agent, _)| shares.of_conversation(session, agent).is_none()).collect())
}

fn is_gone(share: &str) -> bool {
    crate::daemon::with_sharing(|shares, joined| crate::sharing::is_gone(shares, joined, share))
}

fn share_of_space(space: &str) -> Option<&str> {
    model::share_of_space(space)
}

pub(super) fn save_layouts(own: &mut layouts::Layouts, model: &model::Model) {
    layouts::save(own, model, |space| share_of_space(space).is_some_and(is_gone));
}

fn kind_of(share: &str) -> Option<Kind> {
    crate::daemon::with_sharing(|shares, joined| {
        let hosted = shares.get(share).filter(|s| !s.is_over()).map(|s| Kind::Hosted {
            session: s.session.clone(),
            agent: s.agent.clone(),
            project: s.documents_project.clone().filter(|_| s.documents == Some(true)),
            tasks: s.tasks == Some(true),
            diff: s.diff == Some(true),
        });
        hosted.or_else(|| joined.get(share).map(|view| Kind::Joined { agent: view.agent_name() }))
    })
}

/// Whether guests see `part` in this share. The conversation, the chat and the people are in every share.
fn has(share: &str, kind: &Kind, part: Part) -> bool {
    match (part, kind) {
        (Part::Agent | Part::Chat | Part::People, _) => true,
        (Part::Documents, Kind::Hosted { project, .. }) => project.is_some(),
        (Part::Tasks, Kind::Hosted { tasks, .. }) => *tasks,
        (Part::Diff, Kind::Hosted { diff, .. }) => *diff,
        (Part::Documents | Part::Diff | Part::Tasks, Kind::Joined { .. }) => crate::daemon::with_joined(|joined| joined.get(share).is_some_and(|view| view.has_part(part.word()))),
    }
}

fn shows(share: &str, kind: &Kind, part: Part, content: Option<&Content>) -> bool {
    let Some(Content::View { view, props }) = content else { return false };
    match (part, kind) {
        (Part::Agent, Kind::Hosted { session, agent, .. }) => {
            view == crate::conversation_view::VIEW && props["session"] == session.as_str() && crate::sessions::agents::of_pane(props) == Some(agent.as_str())
        }
        (Part::Agent, Kind::Joined { .. }) => view == guest_view::VIEW && props["joined"] == share,
        (Part::Chat, _) => view == chat_view::VIEW && props["share"] == share,
        (Part::People, _) => view == people::VIEW && props["share"] == share,
        (Part::Documents, Kind::Hosted { project, .. }) => view == crate::drive_view::VIEW && props["share"] == share && project.as_deref().is_some_and(|project| props["project"] == project),
        (Part::Documents, Kind::Joined { .. }) => view == documents::VIEW && props["share"] == share,
        (Part::Diff, _) => view == share_diff::VIEW && props["share"] == share,
        // The pane keeps what the person filters by in its props, so any Tasks view in the share's space is this part.
        (Part::Tasks, Kind::Hosted { .. }) => view == crate::tasks_view::VIEW,
        (Part::Tasks, Kind::Joined { .. }) => view == tasks::VIEW && props["share"] == share,
    }
}

impl AppWindow {
    pub(super) fn sync_share_trees(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.share_trees.is_none() {
            let (hosting, joined) = (cx.new(|cx| ShareTree::new(Side::Hosting, cx)), cx.new(|cx| ShareTree::new(Side::Joined, cx)));
            let mut events = Vec::new();
            for tree in [&hosting, &joined] {
                events.push(cx.subscribe_in(tree, window, |this, _, event: &TreeEvent, window, cx| match event {
                    TreeEvent::Show { share } => this.run("share.show", json!({ "share": share }), window, cx),
                    TreeEvent::Open { share, part } => this.run("share.show", json!({ "share": share, "part": part.word() }), window, cx),
                    TreeEvent::Menu { share, part, anchor } => this.open_share_menu(share, *part, *anchor, window, cx),
                }));
                events.push(cx.observe(tree, |_, _, cx| cx.notify()));
            }
            self.share_trees = Some(ShareTrees { hosting, joined, _events: events });
        }
    }

    /// The share whose space the window shows, and the part its focused pane shows.
    fn shown_share(&self) -> Option<(String, Option<Part>)> {
        let share = share_of_space(self.model.active.as_deref()?)?.to_owned();
        let pane = self.model.focused_pane();
        let part = kind_of(&share).zip(pane).and_then(|(kind, pane)| {
            let content = self.model.tab_of(&pane)?.root.find(&pane)?.content();
            Part::ALL.into_iter().find(|part| shows(&share, &kind, *part, content))
        });
        Some((share, part))
    }

    pub(super) fn render_share_side(&self, block: &str, side: Side, cx: &mut Context<Self>) -> AnyElement {
        let Some(trees) = &self.share_trees else { return div().into_any_element() };
        let tree = trees.of(side).clone();
        let (filter, shown) = (self.code_filter(), self.shown_share());
        tree.update(cx, |tree, cx| {
            tree.set_filter(filter, cx);
            tree.select(shown, cx);
        });
        let count = tree.read(cx).entries().len();
        let folded = self.shown_chrome().find(block).is_some_and(|n| n.collapsed);
        let (section, menu_section) = (block.to_owned(), block.to_owned());
        let (id, title, action) = match side {
            Side::Hosting => ("shares-hosting-heading", "Hosting", self.share_new_button(cx).into_any_element()),
            Side::Joined => (
                "shares-joined-heading",
                "Joined",
                sidebar_icons::header_button("shares-join", Icon::Plus)
                    .debug_selector(|| "shares-join".into())
                    .tooltip(|_, cx| cx.new(|_| Tip("Join with an invite link".into())).into())
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|this, _, window, cx| {
                        cx.stop_propagation();
                        this.run("share.join.open", json!({}), window, cx)
                    }))
                    .into_any_element(),
            ),
        };
        let heading = ui::section_header(id, title, vec![action], Some(count), folded)
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.open_sections_menu(Some(&menu_section), window, cx);
                }),
            )
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, window, cx| this.run("layout.collapse", json!({ "id": section }), window, cx)));
        let meter = self.section_meter(block, cx);
        tree.update(cx, |tree, _| tree.set_meter(meter.clone()));
        div().size_full().flex().flex_col().min_h_0().child(meter.measure(SectionPart::Head, heading)).child(div().flex_1().min_h_0().child(tree)).into_any_element()
    }

    fn share_new_button(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let none = shareable().is_empty();
        let tip = if none { "No conversation is running to share" } else { "Share a conversation" };
        let anchor = "shares-new";
        let anchors = self.share_anchors.clone();
        sidebar_icons::header_button(anchor, Icon::Plus)
            .debug_selector(move || anchor.into())
            .child(self.share_anchors.track(anchor))
            .tooltip(move |_, cx| cx.new(|_| Tip(tip.into())).into())
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .when(none, |d| d.opacity(tokens::fade::DISABLED).cursor_default())
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                this.open_shareable_menu(anchors.bounds(anchor), window, cx);
            }))
    }

    /// The menu of the conversations that can be shared; each row opens its Share form.
    fn open_shareable_menu(&mut self, anchor: Option<Bounds<Pixels>>, window: &mut Window, cx: &mut Context<Self>) {
        let rows: Vec<crate::inbox_view::panel::MenuRow> =
            shareable().into_iter().map(|(session, agent, label)| (label, "message-square", "share.open", json!({ "session": session, "agent": agent }), false)).collect();
        if !rows.is_empty() {
            self.open_row_menu_of(&rows, anchor, window, cx);
        }
    }

    fn share_menu(&self, share: &str, part: Option<Part>) -> Vec<crate::inbox_view::panel::MenuRow> {
        let Some(kind) = kind_of(share) else { return Vec::new() };
        if let Some(part) = part {
            let mut rows = vec![("Open".to_owned(), "square", "share.show", json!({ "share": share, "part": part.word() }), false)];
            let beside = self.model.space(&model::shared_space(share)).and_then(|space| space.active_tab()).is_some_and(|tab| !tab.root.panes().iter().any(|n| shows(share, &kind, part, n.content())));
            if beside {
                rows.push(("Split right".to_owned(), "split-right", "share.show", json!({ "share": share, "part": part.word(), "split": true }), false));
            }
            return rows;
        }
        match kind {
            Kind::Hosted { session, agent, .. } => vec![
                ("Open in Code".to_owned(), "git-branch", "nav.go", json!({ "session": session, "agent": agent }), false),
                ("People".to_owned(), "user", "share.show", json!({ "share": share, "part": Part::People.word() }), false),
                ("Stop sharing".to_owned(), "x", "share.stop", json!({ "share": share }), true),
            ],
            Kind::Joined { .. } => {
                let over = crate::daemon::with_joined(|j| j.get(share).is_none_or(|v| v.is_over()));
                vec![
                    ("People".to_owned(), "user", "share.show", json!({ "share": share, "part": Part::People.word() }), false),
                    ((if over { "Close" } else { "Leave" }).to_owned(), "x", "share.leave", json!({ "joined": share }), false),
                ]
            }
        }
    }

    fn open_share_menu(&mut self, share: &str, part: Option<Part>, anchor: Option<Bounds<Pixels>>, window: &mut Window, cx: &mut Context<Self>) {
        let rows = self.share_menu(share, part);
        if !rows.is_empty() {
            self.open_row_menu_of(&rows, anchor, window, cx);
        }
    }

    /// `share.show`: the Share page with a share as it was left. `part` shows that part of it, in the tab that has it or a new one, and
    /// `split` puts it beside the focused pane. `role_list` (a guest id) opens that guest's role list in the People pane, and
    /// `document` a document of a joined share by its place in the list.
    ///
    /// One window owns a joined share's tabs (`sharing::owners`): another window's claim is an error here.
    pub(super) fn show_share(&mut self, args: &Value, window: &mut Window, cx: &mut Context<Self>) -> Result<Value, String> {
        let share = Self::owned(args, "share").ok_or("share.show needs share")?;
        let part = match Self::arg(args, "part") {
            Some(word) => Some(Part::from_word(word).ok_or_else(|| format!("share.show: a share has no part {word:?}"))?),
            None => None,
        };
        let split = args.get("split").and_then(Value::as_bool).unwrap_or(false);
        let kind = kind_of(&share).ok_or("The shared conversation is gone.")?;
        if matches!(kind, Kind::Joined { .. }) && owners::claim(&share, self.guest_key) == Claim::Elsewhere {
            return Err("This shared conversation is open in another window.".to_owned());
        }
        if let Some(part) = part.filter(|part| !has(&share, &kind, *part)) {
            return Err(format!("Guests see no {} in this share.", part.word()));
        }
        let document = Self::owned(args, "document");
        if document.is_some() && !matches!(part, Some(Part::Documents)) {
            return Err("share.show: document needs part documents".to_owned());
        }
        let space = model::shared_space(&share);
        if let Some(saved) = layouts::load().get(&space) {
            layouts::restore(&mut self.model, &space, saved);
        }
        if self.layout_name != PAGE {
            self.dispatch("page.open", &json!({ "kind": PAGE }), false, window, cx);
        }
        // A page that arrives with nothing to show opens its first item later: this share is what it shows.
        self.first_item_for = None;
        self.empty_session = None;
        self.stopped_share = None;
        let has_tabs = self.model.space(&space).is_some_and(|s| !s.tabs.is_empty());
        if has_tabs {
            self.model.active = Some(space.clone());
        }
        let shown = match part {
            None if has_tabs => self.model.focused_pane(),
            part => Some(self.show_share_part(&share, &kind, part.unwrap_or(Part::Agent), split && has_tabs)),
        };
        self.sync_pane_views(window, cx);
        if let Some((view, _)) = shown.as_ref().and_then(|pane| self.chat_views.get(pane)) {
            view.clone().update(cx, |view, cx| view.focus(window, cx));
        }
        if let Some(guest) = args["role_list"].as_u64() {
            let view = shown.as_ref().and_then(|pane| self.people_views.get(pane)).map(|(view, _)| view.clone()).ok_or("share.show: role_list needs part people")?;
            let guest = u8::try_from(guest).map_err(|_| "share.show: role_list is a guest id".to_owned())?;
            view.update(cx, |view, cx| view.open_role_list(guest, window, cx))?;
        }
        if let (Some(path), Some((view, _))) = (&document, shown.as_ref().and_then(|pane| self.drive_views.get(pane))) {
            view.clone().update(cx, |view, cx| view.open(None, Some(path.clone()), window, cx));
        }
        if let (Some(path), Some(view)) = (document, shown.as_ref().and_then(|pane| self.document_views.get(pane))) {
            if !view.clone().update(cx, |view, cx| view.show(&path, cx)) {
                return Err(format!("share.show: the share lists no document {path}"));
            }
        }
        Ok(json!({ "space": space, "pane": shown }))
    }

    fn show_share_part(&mut self, share: &str, kind: &Kind, part: Part, split: bool) -> String {
        let space = model::shared_space(share);
        let content = match (part, kind) {
            (Part::Agent, Kind::Hosted { session, agent, .. }) => self.conversation_content(session, agent),
            (Part::Agent, Kind::Joined { .. }) => Content::View { view: guest_view::VIEW.to_owned(), props: json!({ "joined": share }) },
            (Part::Chat, _) => Content::View { view: chat_view::VIEW.to_owned(), props: chat_view::props(share) },
            (Part::People, _) => Content::View { view: people::VIEW.to_owned(), props: json!({ "share": share }) },
            // The host reads its own project where it always does: in the Drive view, here with the threads the guests see.
            (Part::Documents, Kind::Hosted { project, .. }) => Content::View { view: crate::drive_view::VIEW.to_owned(), props: json!({ "project": project, "share": share }) },
            (Part::Documents, Kind::Joined { .. }) => Content::View { view: documents::VIEW.to_owned(), props: json!({ "share": share }) },
            (Part::Diff, _) => Content::View { view: share_diff::VIEW.to_owned(), props: json!({ "share": share }) },
            (Part::Tasks, Kind::Hosted { session, .. }) => Content::View { view: crate::tasks_view::VIEW.to_owned(), props: json!({ "query": format!("session:{session}") }) },
            (Part::Tasks, Kind::Joined { .. }) => Content::View { view: tasks::VIEW.to_owned(), props: json!({ "share": share }) },
        };
        let beside = self.model.focused_pane().filter(|_| split);
        if let Some(beside) = beside {
            let pane = self.model.fresh_id_on("p", None);
            self.model.split_with(&beside, Axis::Row, Node::block(pane.clone(), content));
            self.model.focus_pane(&pane);
            return pane;
        }
        let open = self.model.space(&space).into_iter().flat_map(|s| &s.tabs).find_map(|t| Some(t.root.panes().into_iter().find(|n| shows(share, kind, part, n.content()))?.id.clone()));
        if let Some(pane) = open {
            self.model.focus_pane(&pane);
            return pane;
        }
        let name = match (part, kind) {
            // The conversation names its own tab.
            (Part::Agent, Kind::Hosted { .. }) => String::new(),
            (_, Kind::Hosted { agent, .. } | Kind::Joined { agent }) => part.label(agent),
        };
        let (tab, pane) = (self.model.fresh_id_on("tb", None), self.model.fresh_id_on("p", None));
        self.model.place_tab(&space, Tab::with_pane(&tab, &name, Node::block(pane.clone(), content)), "", true);
        pane
    }

    /// Builds the People view of each pane that shows one and drops those whose pane is gone.
    pub(super) fn sync_people_views(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let panes: Vec<(String, String)> = self.view_blocks(people::VIEW).into_iter().filter_map(|(id, props)| Some((id, props["share"].as_str()?.to_owned()))).collect();
        self.people_views.retain(|id, _| panes.iter().any(|(pane, _)| pane == id));
        for (pane, share) in panes {
            if self.people_views.contains_key(&pane) {
                continue;
            }
            let view = cx.new(|cx| PeopleView::new(share.clone(), window, cx));
            let events = cx.subscribe_in(&view, window, move |this, view, event: &PeopleEvent, window, cx| this.people_asked(&share, view, event, window, cx));
            self.people_views.insert(pane, (view, events));
        }
    }

    pub(super) fn sync_chat_views(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let panes: Vec<(String, String)> = self.view_blocks(chat_view::VIEW).into_iter().filter_map(|(id, props)| Some((id, props["share"].as_str()?.to_owned()))).collect();
        self.chat_views.retain(|id, (view, _)| panes.iter().any(|(pane, share)| pane == id && view.read(cx).share() == share));
        for (pane, share) in panes {
            if self.chat_views.contains_key(&pane) {
                continue;
            }
            let view = cx.new(|cx| ChatView::new(share.clone(), window, cx));
            let events = cx.subscribe_in(&view, window, move |this, _, ChatEvent::Send(text), window, cx| {
                let hosted = crate::daemon::with_shares(|shares| shares.get(&share).is_some());
                let (op, key) = if hosted { ("share.chat", "share") } else { ("share.joined_chat", "joined") };
                this.proposal_call(op, json!({ key: share, "text": text }), window, cx);
            });
            self.chat_views.insert(pane, (view, events));
        }
    }

    pub(super) fn sync_shared_tasks_views(&mut self, cx: &mut Context<Self>) {
        let panes: Vec<(String, String)> = self.view_blocks(tasks::VIEW).into_iter().filter_map(|(id, props)| Some((id, props["share"].as_str()?.to_owned()))).collect();
        self.shared_tasks_views.retain(|id, view| panes.iter().any(|(pane, share)| pane == id && view.read(cx).share() == share));
        for (pane, share) in panes {
            if !self.shared_tasks_views.contains_key(&pane) {
                let calls = self.session_calls.clone();
                self.shared_tasks_views.insert(pane, cx.new(|cx| TasksPane::new(share, calls, cx)));
            }
        }
    }

    /// The Diff pane of a share: the host's reads the session's own diff, a guest's the host's through its daemon. A pane whose share
    /// changed its kind or is gone is built again.
    pub(super) fn sync_share_diff_views(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let panes: Vec<(String, String)> = self.view_blocks(share_diff::VIEW).into_iter().filter_map(|(id, props)| Some((id, props["share"].as_str()?.to_owned()))).collect();
        self.share_diff_views.retain(|id, (_, share, _)| panes.iter().any(|(pane, shown)| pane == id && shown == share));
        for (pane, share) in panes {
            if self.share_diff_views.contains_key(&pane) {
                continue;
            }
            let calls = self.session_calls.clone();
            let view = match kind_of(&share) {
                Some(Kind::Hosted { session, .. }) => {
                    let source: Arc<dyn crate::diff_view::data::DiffSource> = if cfg!(test) { Arc::new(crate::diff_view::data::NoDaemon) } else { Arc::new(crate::diff_view::data::DaemonSource) };
                    let threads = crate::sharing::threads::Source::Hosted(share.clone());
                    cx.new(|cx| crate::diff_view::DiffView::shared(session, source, threads, calls, None, window, cx))
                }
                Some(Kind::Joined { .. }) => {
                    let guest = Arc::new(SharedDiffSource::new(share.clone(), calls.clone()));
                    let threads = crate::sharing::threads::Source::Joined(share.clone());
                    cx.new(|cx| crate::diff_view::DiffView::shared(share.clone(), guest.clone(), threads, calls, Some(guest), window, cx))
                }
                None => continue,
            };
            let events = cx.subscribe_in(&view, window, |this, _, event: &crate::diff_view::DiffEvent, window, cx| {
                if let crate::diff_view::DiffEvent::Toast(notification) = event {
                    this.open_overlay(mods::new_overlay_id(), json!({ "kind": "toast", "notification": notification }), window, cx);
                }
            });
            self.share_diff_views.insert(pane, (view, share, events));
        }
    }

    pub(super) fn sync_document_views(&mut self, cx: &mut Context<Self>) {
        let panes: Vec<(String, String)> = self.view_blocks(documents::VIEW).into_iter().filter_map(|(id, props)| Some((id, props["share"].as_str()?.to_owned()))).collect();
        self.document_views.retain(|id, view| panes.iter().any(|(pane, share)| pane == id && view.read(cx).share() == share));
        for (pane, share) in panes {
            if !self.document_views.contains_key(&pane) {
                let calls = self.session_calls.clone();
                self.document_views.insert(pane, cx.new(|cx| DocumentsView::new(share, calls, cx)));
            }
        }
    }

    /// The chat button of a conversation's bar: the share's Chat pane beside `pane`, in the tab the person is in, or away again.
    pub(super) fn toggle_chat(&mut self, share: &str, pane: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.model.tab_of(pane) else { return };
        let is_chat = |n: &&Node| matches!(n.content(), Some(Content::View { view, props }) if view == chat_view::VIEW && props["share"] == share);
        if let Some(open) = tab.root.panes().into_iter().find(is_chat).map(|n| n.id.clone()) {
            return self.run("pane.close", json!({ "pane": open }), window, cx);
        }
        let machine = self.model.space_of(pane).and_then(|s| s.machine.clone());
        if let Err(why) = self.require_document(machine.as_deref()) {
            return self.open_error_toast("Couldn't open the chat", &why, window, cx);
        }
        let new = self.model.fresh_id_on("p", machine.as_deref());
        let content = Content::View { view: chat_view::VIEW.to_owned(), props: chat_view::props(share) };
        self.model.split_with(pane, Axis::Row, Node::block(new.clone(), content));
        self.model.focus_pane(&new);
        self.sync(window, cx);
        if let Some((view, _)) = self.chat_views.get(&new) {
            view.clone().update(cx, |view, cx| view.focus(window, cx));
        }
    }

    /// Tells the conversations of the open tab which Chat panes are beside them, for their chat buttons. Called once a frame, as every way
    /// of showing a pane ends in one.
    pub(super) fn note_shown_chats(&self, cx: &mut Context<Self>) {
        let Some(tab) = self.model.active_tab() else { return };
        let panes: Vec<&Node> = tab.root.panes().into_iter().filter(|n| tab.zoomed.as_ref().is_none_or(|zoomed| *zoomed == n.id)).collect();
        let mut shown: BTreeMap<String, bool> = BTreeMap::new();
        for (view, _) in panes.iter().filter_map(|n| self.chat_views.get(&n.id)) {
            let view = view.read(cx);
            *shown.entry(view.share().to_owned()).or_default() |= view.follows();
        }
        for pane in panes {
            if let Some((view, _)) = self.conversation_views.get(&pane.id) {
                view.update(cx, |view, cx| view.set_chats_shown(&shown, cx));
            } else if let Some((view, _)) = self.guest_views.get(&pane.id) {
                view.update(cx, |view, cx| view.set_chat_shown(shown.get(view.joined_id()).copied(), cx));
            }
        }
    }

    fn people_asked(&mut self, share: &str, view: &Entity<PeopleView>, event: &PeopleEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            PeopleEvent::Answer { guest, allow } => self.run(if *allow { "share.allow" } else { "share.deny" }, json!({ "share": share, "guest": guest }), window, cx),
            PeopleEvent::Remove { guest, name } => self.ask_to_remove_guest(share, *guest, name, window, cx),
            PeopleEvent::SetRole { guest, role } => self.pick_guest_role(Some(view.clone()), share, *guest, *role, window, cx),
            PeopleEvent::Invite { session, agent } => self.open_share_dialog(session.clone(), agent.clone(), window, cx),
            PeopleEvent::CopyLink => self.copy_invite_link(view.clone(), share, window, cx),
            PeopleEvent::TurnOffLink => self.share_call("share.uninvite", json!({ "share": share }), window, cx),
            PeopleEvent::ShowDocuments(on) => self.share_call("share.parts", json!({ "share": share, "documents": on }), window, cx),
            PeopleEvent::ShowTasks(on) => self.share_call("share.parts", json!({ "share": share, "tasks": on }), window, cx),
            PeopleEvent::ShowDiff(on) => self.share_call("share.parts", json!({ "share": share, "diff": on }), window, cx),
            PeopleEvent::ShowHeld { path, version } => {
                let (title, detail) = crate::sharing::people::show_held_question(path);
                let params = json!({ "share": share, "path": path, "version": version });
                self.ask_then(title, &detail, "Show to guests", false, move |this, window, cx| this.share_call("share.diff_show", params.clone(), window, cx), window, cx)
            }
            PeopleEvent::Extend => self.run("share.extend", json!({ "share": share }), window, cx),
            PeopleEvent::Stop => self.ask_to_stop_share(share, window, cx),
            PeopleEvent::Leave => self.leave_joined(share, window, cx),
            PeopleEvent::SetLevel(level) => self.pick_share_level(share, view, *level, window, cx),
            PeopleEvent::StopAgent { session, agent } => {
                let name = crate::programs::name(agent);
                let detail = format!("{name} may still act without asking. This closes it; its conversation stays, and opening it again resumes it in your own mode.");
                self.ask(&format!("Stop {name}?"), &detail, "Stop agent", "conversation.close", json!({ "session": session, "agent": agent }), window, cx)
            }
        }
    }

    /// A person's pick in the Commands list. Skip all permissions asks first, every time: it lets the agent act with no approval, also on what
    /// Editors send. The other levels only narrow what runs unasked, so they go at once.
    pub(super) fn pick_share_level(&mut self, share: &str, view: &Entity<PeopleView>, level: crate::sharing::commands::Level, window: &mut Window, cx: &mut Context<Self>) {
        if level != crate::sharing::commands::Level::Skip {
            return self.share_level_call(view.clone(), share, level, window, cx);
        }
        let facts = crate::daemon::with_shares(|shares| shares.get(share).map(|found| (crate::programs::name(&found.agent), found.skip_mode.clone())));
        let Some((agent, skip_mode)) = facts else {
            view.update(cx, |view, cx| view.level_failed(Some("The share is gone."), cx));
            return;
        };
        let (title, detail) = crate::sharing::commands::skip_question(&agent, skip_mode.as_deref());
        let dialog = cx.new(|cx| crate::confirm::Confirm::new(title, detail, "Skip permissions", true, cx));
        let (share, view) = (share.to_owned(), view.clone());
        let subscription = cx.subscribe_in(&dialog, window, move |this, _, event: &crate::confirm::ConfirmEvent, window, cx| {
            this.close_question(window, cx);
            match event {
                crate::confirm::ConfirmEvent::Confirm => this.share_level_call(view.clone(), &share, level, window, cx),
                crate::confirm::ConfirmEvent::Cancel => view.update(cx, |view, cx| view.level_failed(None, cx)),
            }
        });
        self.question = Some((dialog, subscription));
        cx.notify();
    }

    /// `share.level` in the background. A failure puts the daemon's level back in the list and says why on the Commands row.
    fn share_level_call(&mut self, view: Entity<PeopleView>, share: &str, level: crate::sharing::commands::Level, window: &mut Window, cx: &mut Context<Self>) {
        let (params, calls) = (json!({ "share": share, "level": level.word() }), self.session_calls.clone());
        cx.spawn_in(window, async move |this, cx| {
            let result = cx.background_executor().spawn(async move { calls.lifecycle("share.level", params) }).await;
            if let Err(e) = result {
                let _ = this.update_in(cx, |this, window, cx| {
                    if this.shows_people(&view) {
                        view.update(cx, |view, cx| view.level_failed(Some(&e.message), cx));
                    } else {
                        this.open_error_toast("Couldn't change who answers the agent", &e.message, window, cx);
                    }
                });
            }
        })
        .detach();
    }

    /// A People pane of this share, for what a call about a guest has to say.
    pub(super) fn people_view_of(&self, share: &str, cx: &App) -> Option<Entity<PeopleView>> {
        self.people_views.values().map(|(view, _)| view).find(|view| view.read(cx).share() == share).cloned()
    }

    pub(super) fn shows_people(&self, view: &Entity<PeopleView>) -> bool {
        self.people_views.values().any(|(shown, _)| shown == view)
    }

    /// Refuses anything but the share's own parts in its tabs: a terminal there would be in no session and on no machine.
    pub(super) fn keep_to_share(&self, space: &str) -> Result<(), String> {
        // With no tab open the page has a space of its own, which would take one.
        let page = self.layout_name == PAGE && model::is_page_space(space);
        if page || model::is_shared_space(space) { Err(ONLY_ITS_OWN.to_owned()) } else { Ok(()) }
    }

    /// What decides whether `sync_share_spaces` can find anything new.
    fn share_look(&self, cx: &Context<Self>) -> GuestLook {
        let (shares, joined) = crate::daemon::with_sharing(|s, j| (s.changes, j.changes));
        GuestLook { shares, joined, owners: owners::changes(), windows: cx.windows().len(), tabs: self.model.tabs().count() }
    }

    /// Brings back the tabs of the shares that still run and drops those of the shares that are gone. It looks only when a share, an owner,
    /// the open windows or this window's tabs changed.
    pub(super) fn sync_share_spaces(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let look = self.share_look(cx);
        if look == self.guest_seen {
            return;
        }
        owners::keep_only(&crate::daemon::with_joined(|j| j.open_ids()));
        owners::release_closed(cx.windows().iter().map(|w| owners::WindowKey::of(w.window_id().as_u64())));
        crate::daemon::with_joined(|j| self.left_joined.lock().unwrap().retain(|id| j.get(id).is_some_and(|v| !v.is_over())));
        let gone: Vec<String> = self.model.spaces.iter().map(|s| s.id.clone()).filter(|id| share_of_space(id).is_some_and(is_gone)).collect();
        for space in &gone {
            self.drop_share_space(space, cx);
        }
        // The button that closes a Chat pane beside a conversation in Code goes with the share.
        let left: Vec<String> = self
            .view_blocks(chat_view::VIEW)
            .into_iter()
            .filter(|(_, props)| props["share"].as_str().is_some_and(is_gone))
            .map(|(pane, _)| pane)
            .filter(|pane| self.model.tab_of(pane).is_some())
            .collect();
        let shown = self.model.active.clone();
        for pane in &left {
            self.model.remove_pane(pane);
        }
        self.keep_ended_session_shown(shown, window, cx);
        let mut restored = false;
        for (space, saved) in layouts::load() {
            let Some(share) = share_of_space(&space) else { continue };
            if self.model.space(&space).is_some() || is_gone(share) {
                continue;
            }
            let free = match kind_of(share) {
                Some(Kind::Hosted { .. }) => true,
                Some(Kind::Joined { .. }) => owners::claim(share, self.guest_key) != Claim::Elsewhere,
                None => false,
            };
            restored |= free && layouts::restore(&mut self.model, &space, &saved);
        }
        if restored && self.layout_name == PAGE && self.model.active.is_none() && self.stopped_share.is_none() {
            self.model.active = self.last_share_space();
        }
        if !gone.is_empty() || !left.is_empty() || restored {
            self.sync(window, cx);
        }
        self.guest_seen = self.share_look(cx);
    }

    /// The space the Share page showed last, here or before the app started again; else the first one with tabs.
    fn last_share_space(&self) -> Option<String> {
        let tabs = crate::pages::load(&crate::pages::kinds());
        let page = tabs.active_tab().filter(|t| t.kind == PAGE).and_then(|t| t.space.clone());
        let before = self.initial_view.as_ref().and_then(|v| v.active().map(str::to_owned));
        let known = |id: &String| model::is_shared_space(id) && self.model.space(id).is_some();
        before.filter(known).or(page.filter(known)).or_else(|| self.model.spaces.iter().map(|s| s.id.clone()).find(known))
    }

    fn drop_share_space(&mut self, space: &str, cx: &mut Context<Self>) {
        if self.model.active.as_deref() == Some(space) {
            let session = self.model.space(space).into_iter().flat_map(|s| &s.tabs).flat_map(|t| conversation_agents_of(t.root.panes())).map(|(session, _)| session).next();
            self.stopped_share = session.map(|session| {
                let name = crate::daemon::with_sessions(|d| d.items.get(&session).and_then(|s| s["name"].as_str()).map(str::to_owned));
                StoppedShare { name: name.unwrap_or_else(|| "this conversation".to_owned()), session }
            });
        }
        self.model.remove_space(space);
        layouts::forget(space);
        cx.notify();
    }

    /// The person closed the last tab of a share. It keeps running and its row stays in the tree, except a joined share that is over: closing
    /// it forgets it.
    pub(super) fn share_space_closed(&mut self, space: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(share) = share_of_space(space) else { return };
        layouts::forget(space);
        owners::release(share, self.guest_key);
        if crate::daemon::with_joined(|j| j.get(share).is_some_and(|v| v.is_over())) {
            self.leave_joined(share, window, cx);
        }
    }

    pub(super) fn first_share(&self, side: Side, cx: &App) -> Option<Option<FirstItem>> {
        let loaded = crate::daemon::with_sharing(|shares, joined| match side {
            Side::Hosting => shares.loaded,
            Side::Joined => joined.listed,
        });
        let trees = self.share_trees.as_ref().filter(|_| loaded)?;
        Some(trees.of(side).read(cx).first().map(FirstItem::Share))
    }

    /// The Share page with no tab to show.
    pub(super) fn render_share_empty(&self, radius: Pixels, cx: &mut Context<Self>) -> AnyElement {
        let button = |id: &'static str, label: &str, kind: ButtonKind| Button::new(id, label.to_owned(), kind);
        let (loaded, off, any) =
            crate::daemon::with_sharing(|shares, joined| (shares.loaded, shares.is_off(crate::daemon::LOCAL_MACHINE), !shares.hosted().is_empty() || joined.shown().next().is_some()));
        let (title, words, buttons) = if let Some(stopped) = &self.stopped_share {
            let session = stopped.session.clone();
            let open =
                button("share-empty-code", "Open in Code", ButtonKind::Secondary).on_click(cx.listener(move |this, _, window, cx| this.run("nav.go", json!({ "session": session }), window, cx)));
            (format!("{} is no longer shared", stopped.name), "The conversation is still in Code, as you left it.", vec![open.into_any_element()])
        } else if !loaded {
            return empty_view::empty_surface(radius).into_any_element();
        } else if any {
            ("No tab open".to_owned(), "Pick a share in the sidebar.", Vec::new())
        } else {
            let join = button("share-empty-join", "Join with a link", ButtonKind::Secondary).on_click(cx.listener(|this, _, window, cx| this.run("share.join.open", json!({}), window, cx)));
            if off {
                let on = button("share-empty-on", "Turn on sharing", ButtonKind::Primary)
                    .on_click(cx.listener(|this, _, window, cx| this.share_call("share.settings", json!({ "machine": crate::daemon::LOCAL_MACHINE, "enabled": true }), window, cx)));
                ("Sharing is off on this computer".to_owned(), "While it is off, nobody can join you. You can still join others.", vec![join.into_any_element(), on.into_any_element()])
            } else {
                let anchors = self.share_anchors.clone();
                let share = button("share-empty-new", "Share a conversation", ButtonKind::Primary)
                    .disabled(shareable().is_empty())
                    .on_click(cx.listener(move |this, _, window, cx| this.open_shareable_menu(anchors.bounds("share-empty-new"), window, cx)));
                let share = div().relative().child(share).child(self.share_anchors.track("share-empty-new"));
                ("Work on something together".to_owned(), "Share a conversation with up to four people, or join one with an invite link.", vec![join.into_any_element(), share.into_any_element()])
            }
        };
        empty_view::empty_surface(radius)
            .child(
                div()
                    .debug_selector(|| "share-empty".into())
                    .w_full()
                    .max_w(z(420.0))
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(z(8.0))
                    .p(z(12.0))
                    .text_center()
                    .whitespace_normal()
                    .child(div().text_size(z(tokens::text::HEADING)).font_weight(FontWeight::SEMIBOLD).text_color(c("foreground")).child(title))
                    .child(div().w_full().text_size(z(tokens::text::FIELD)).text_color(c("muted")).child(words))
                    .child(div().mt(z(8.0)).flex().flex_wrap().justify_center().gap(z(8.0)).children(buttons)),
            )
            .into_any_element()
    }
}
