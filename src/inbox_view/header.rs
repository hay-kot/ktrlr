//! What a person does with a card: open its link, copy it, archive it, hand it to a session, or run an `actions.yml` action. The same
//! actions show on a card in the column and in the opened card's bar.

use gpui::prelude::FluentBuilder as _;
use gpui::*;

use super::{InboxView, InboxViewEvent, Item};
use crate::settings::{color as c, z};
use crate::ui::{self, Icon, Tone, sidebar_icons, tokens};
use serde_json::json;

/// Where a set of item actions sits: its element ids and debug selectors start with this.
#[derive(Clone, Copy, PartialEq)]
pub enum Place {
    Card,
    Panel,
}

impl Place {
    fn prefix(self) -> &'static str {
        match self {
            Place::Card => "inbox-card",
            Place::Panel => "inbox",
        }
    }
}

fn tip(text: &'static str) -> impl Fn(&mut Window, &mut App) -> AnyView {
    move |_, cx| cx.new(|_| ui::Tip(text.into())).into()
}

/// An id without the `local/` the hub's own records may carry, so `local/i-1` and `i-1` compare equal.
pub(super) fn bare(id: &str) -> &str {
    id.strip_prefix("local/").unwrap_or(id)
}

/// The sessions whose `source_item` is `item`, as (id, name), oldest first.
pub fn sessions_from(item: &str) -> Vec<(String, String)> {
    crate::daemon::with_sessions(|s| linked_to(&s.items, item))
}

fn linked_to(sessions: &std::collections::BTreeMap<String, serde_json::Value>, item: &str) -> Vec<(String, String)> {
    let mut linked: Vec<(i64, String, String)> = sessions
        .iter()
        .filter(|(_, s)| s["source_item"].as_str().is_some_and(|from| bare(from) == bare(item)))
        .map(|(id, s)| (s["created_at"].as_i64().unwrap_or(0), id.clone(), s["name"].as_str().filter(|n| !n.is_empty()).unwrap_or(id).to_owned()))
        .collect();
    linked.sort();
    linked.into_iter().map(|(_, id, name)| (id, name)).collect()
}

impl InboxView {
    /// Open in browser first (Hayden), then copy the link and archive. A button that cannot act stays in place, faded.
    pub(super) fn item_actions(&self, item: &Item, place: Place, cx: &mut Context<Self>) -> Div {
        let prefix = place.prefix();
        let url = item.url.clone();
        let openable = ktrlr_card::can_open(&url);
        let key = |what: &str| SharedString::from(format!("{prefix}-{what}-{}", item.id));
        let selector = |what: &'static str| move || format!("{prefix}-{what}");
        let open = {
            let (url, machine) = (url.clone(), item.machine());
            sidebar_icons::row_button(key("open"), Icon::ExternalLink)
                .debug_selector(selector("open-url"))
                .tooltip(tip("Open in browser (o)"))
                .when(!openable, |d| d.opacity(tokens::fade::DISABLED).cursor_default())
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    if openable {
                        crate::links::open_url_from(&url, machine.as_deref(), cx);
                    }
                })
        };
        let copy = sidebar_icons::row_button(key("copy"), Icon::Copy)
            .debug_selector(selector("copy-link"))
            .tooltip(tip("Copy link"))
            .when(!openable, |d| d.opacity(tokens::fade::DISABLED).cursor_default())
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                if openable {
                    cx.write_to_clipboard(ClipboardItem::new_string(url.clone()));
                }
            });
        // An open card shows its Archive all the time, beside these (Hayden, t-edmmurvj).
        let archive = (place != Place::Card || item.archived()).then(|| self.archive_button(item, place, cx));
        // The inbox has its tab already where the view is alone in one.
        let own_tab = (place == Place::Panel).then(|| {
            let args = json!({ "inbox": self.inbox, "item": item.id });
            let alone = self.own_tab || self.session.is_some();
            let why = if self.session.is_some() { "A session's inbox shows beside its session" } else { "This inbox has a tab of its own already" };
            sidebar_icons::row_button(key("own-tab"), Icon::Expand)
                .debug_selector(selector("own-tab"))
                .tooltip(tip(if alone { why } else { "Open in a tab of its own" }))
                .when(alone, |d| d.opacity(tokens::fade::DISABLED).cursor_default())
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.stop_propagation();
                    if !alone {
                        cx.emit(InboxViewEvent::Command("inbox.open", args.clone()));
                    }
                }))
        });
        let handoff = (place == Place::Panel).then(|| {
            let command = |what: &'static str, glyph: Icon, label: &'static str, command: &'static str| {
                let item = item.id.clone();
                sidebar_icons::row_button(key(what), glyph).debug_selector(selector(what)).tooltip(tip(label)).on_click(cx.listener(move |_, _, _, cx| {
                    cx.stop_propagation();
                    cx.emit(InboxViewEvent::Command(command, json!({ "item": item })));
                }))
            };
            [command("start-session", Icon::Play, "Start session (s)", "inbox.start_session"), command("send", Icon::Send, "Send to session (shift-s)", "inbox.send")]
        });
        // A card's own click only selects it in a full feed, so the way to its updates and sessions is a button too.
        let details = (place == Place::Card).then(|| {
            let id = item.id.clone();
            sidebar_icons::row_button(key("details"), Icon::Sidebar).debug_selector(selector("details")).tooltip(tip("Open the card (Enter)")).on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.select(id.clone(), cx);
                this.show_details(true, cx);
            }))
        });
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(z(2.0))
            .children(handoff.into_iter().flatten())
            .children(own_tab)
            .children(details)
            .child(open)
            .child(copy)
            .children(archive)
            .child(self.actions_button(item, place, cx))
    }

    /// Archive, or Move back to the inbox on an archived card.
    pub(super) fn archive_button(&self, item: &Item, place: Place, cx: &mut Context<Self>) -> Stateful<Div> {
        let prefix = place.prefix();
        let (id, archived) = (item.id.clone(), !item.archived());
        sidebar_icons::row_button(SharedString::from(format!("{prefix}-archive-{}", item.id)), Icon::Archive)
            .debug_selector(move || format!("{prefix}-archive"))
            .tooltip(tip(if archived { "Archive (e)" } else { "Move back to the inbox (e)" }))
            .on_click(cx.listener(move |_, _, _, cx| {
                cx.stop_propagation();
                cx.emit(InboxViewEvent::Archive { item: id.clone(), archived });
            }))
    }

    /// The ⋮: Mark as read or unread, Start session and Send to session, then the `actions.yml` actions that apply to this item's kind.
    fn actions_button(&self, item: &Item, place: Place, cx: &mut Context<Self>) -> Stateful<Div> {
        let actions: Vec<crate::actions::Action> = self.actions.iter().filter(|a| a.applies(&item.kind)).cloned().collect();
        let key = format!("{}-actions-{}", place.prefix(), item.id);
        let (anchors, anchor, id) = (self.anchors.clone(), key.clone(), item.id.clone());
        let mark_read = self.mark_would_read(item);
        sidebar_icons::row_button(SharedString::from(key.clone()), Icon::MoreVertical)
            .relative()
            .child(self.anchors.track(key))
            .debug_selector(move || format!("{}-actions", place.prefix()))
            .tooltip(tip("Actions"))
            .on_click(cx.listener(move |_, _, _, cx| {
                cx.stop_propagation();
                cx.emit(InboxViewEvent::Actions { item: id.clone(), actions: actions.clone(), mark_read, anchor: anchors.bounds(&anchor) });
            }))
    }

    /// The sessions and chats started from this item (`source_item`), on any machine. A click shows one.
    pub(super) fn linked_sessions(&self, item: &Item, cx: &mut Context<Self>) -> Option<Div> {
        let linked = sessions_from(&item.id);
        if linked.is_empty() {
            return None;
        }
        let chips = linked.into_iter().map(|(id, name)| {
            let shown = id.clone();
            div()
                .id(SharedString::from(format!("inbox-session-{id}")))
                .debug_selector(|| "inbox-linked-session".into())
                .cursor_pointer()
                .tooltip(tip("Show this session"))
                .child(ui::chip(name, Some(Icon::Terminal), Tone::Outline))
                .on_click(cx.listener(move |_, _, _, cx| cx.emit(InboxViewEvent::Command("nav.go", json!({ "session": shown })))))
        });
        Some(
            div()
                .debug_selector(|| "inbox-linked-sessions".into())
                .flex()
                .flex_wrap()
                .items_center()
                .gap(z(6.0))
                .child(div().text_size(z(tokens::text::CAPTION)).text_color(c("dim")).child("Sessions"))
                .children(chips),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::linked_to;
    use serde_json::json;

    #[test]
    fn an_item_lists_the_sessions_started_from_it_on_any_machine() {
        let sessions = [
            ("s-2", json!({"name": "later", "created_at": 20, "source_item": "local/i-1"})),
            ("box/s-1", json!({"name": "on box", "created_at": 10, "source_item": "i-1"})),
            ("s-3", json!({"name": "other", "created_at": 5, "source_item": "local/i-9"})),
            ("s-4", json!({"name": "none", "created_at": 1})),
        ]
        .into_iter()
        .map(|(id, v)| (id.to_owned(), v))
        .collect();
        assert_eq!(linked_to(&sessions, "local/i-1"), [("box/s-1".to_owned(), "on box".to_owned()), ("s-2".to_owned(), "later".to_owned())]);
    }
}
