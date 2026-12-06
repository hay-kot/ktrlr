//! The inbox picker of a deliver node: the inboxes of the workflow's machine as `ui::Select` rows, and "New inbox..."
//! as the last row. The node stores the bare inbox id, which is what `deliver.inbox` takes for an inbox on the
//! workflow's own machine.

use serde_json::Value;

use crate::run_view::text;
use crate::ui::select::fuzzy_filter;
use crate::ui::{Icon, SelectItem};

/// The value of the last row. No inbox id looks like it.
pub const NEW_INBOX: &str = "\u{1}new-inbox";

/// Whether a node's field is the inbox picker. The daemon's catalog types it as plain text, so the app names the one field.
pub fn is_inbox_field(node_type: &str, field: &str) -> bool {
    node_type == "deliver" && field == "inbox"
}

#[derive(Clone, Debug, PartialEq)]
pub struct InboxChoice {
    /// The bare id, `in-3k9x0abq`.
    pub id: String,
    pub title: String,
    pub folder: Option<String>,
}

/// The choices of one `inbox.list` answer for `machine`, by title.
pub fn choices_from_reply(reply: &Value, machine: &str) -> Vec<InboxChoice> {
    let bare = |id: &str| id.rsplit('/').next().unwrap_or(id).to_owned();
    let folders: Vec<(String, String)> = reply["folders"].as_array().into_iter().flatten().map(|f| (bare(text(f, "id")), text(f, "name").to_owned())).collect();
    let mut choices: Vec<InboxChoice> = reply["inboxes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|i| text(i, "machine") == machine)
        .map(|i| {
            let id = bare(text(i, "id"));
            let folder = i["folder"].as_str().filter(|f| !f.is_empty()).map(bare).and_then(|f| folders.iter().find(|(id, _)| *id == f).map(|(_, name)| name.clone()));
            InboxChoice { title: Some(text(i, "title")).filter(|t| !t.is_empty()).map_or_else(|| id.clone(), str::to_owned), id, folder }
        })
        .collect();
    choices.sort_by_cached_key(|c| (c.title.to_lowercase(), c.id.clone()));
    choices
}

/// The rows: each inbox with its folder as the quiet second line, then "New inbox...".
pub fn items(choices: &[InboxChoice]) -> Vec<SelectItem> {
    let rows = choices.iter().map(|c| {
        let item = SelectItem::new(c.id.clone(), c.title.clone()).icon(Icon::Inbox).keywords([c.id.clone()]);
        match &c.folder {
            Some(folder) => item.detail(folder.clone()),
            None => item,
        }
    });
    rows.chain(std::iter::once(SelectItem::new(NEW_INBOX, "New inbox...").icon(Icon::Plus))).collect()
}

/// The search: the inboxes that match, then "New inbox..." whatever was typed, so a name that is not there yet can be made.
pub fn rows(query: &str, items: &[SelectItem]) -> Vec<SelectItem> {
    let (new, found): (Vec<SelectItem>, Vec<SelectItem>) = items.iter().cloned().partition(|i| i.value == NEW_INBOX);
    let mut rows = fuzzy_filter(query, &found);
    rows.extend(new);
    rows
}

/// The row to show for the node's `value`: the inbox it names, else the value itself, so an id that matches no listed
/// inbox (a typo, an inbox on another machine, one that is gone) stays visible. None for an empty value.
pub fn selected(value: &str, machine: &str, choices: &[InboxChoice]) -> Option<SelectItem> {
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    let own = value.strip_prefix(machine).and_then(|rest| rest.strip_prefix('/')).unwrap_or(value);
    Some(match choices.iter().find(|c| c.id == own) {
        Some(c) => items(std::slice::from_ref(c)).remove(0),
        None => SelectItem::new(value.to_owned(), value.to_owned()).icon(Icon::Inbox),
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn reply() -> Value {
        json!({
            "machines": [],
            "inboxes": [
                { "id": "in-b", "machine": "local", "title": "Review me", "folder": "local/fo-1" },
                { "id": "local/in-a", "machine": "local", "title": "alpha", "folder": null },
                { "id": "box/in-c", "machine": "box", "title": "Elsewhere", "folder": null },
                { "id": "in-d", "machine": "local", "title": "", "folder": "fo-1" }
            ],
            "folders": [{ "id": "fo-1", "machine": "local", "name": "Pull requests" }]
        })
    }

    #[test]
    fn only_the_workflows_machine_lists_by_title_with_its_folder() {
        let choices = choices_from_reply(&reply(), "local");
        let shown: Vec<(&str, &str, Option<&str>)> = choices.iter().map(|c| (c.id.as_str(), c.title.as_str(), c.folder.as_deref())).collect();
        assert_eq!(shown, [("in-a", "alpha", None), ("in-d", "in-d", Some("Pull requests")), ("in-b", "Review me", Some("Pull requests"))], "bare ids, titles without case, an untitled inbox by its id");
    }

    #[test]
    fn the_last_row_makes_a_new_inbox_and_stays_while_searching() {
        let rows = items(&choices_from_reply(&reply(), "local"));
        assert_eq!(rows.last().map(|r| (r.value.as_ref(), r.label.as_ref())), Some((NEW_INBOX, "New inbox...")));
        assert_eq!(rows[2].detail.as_deref(), Some("Pull requests"), "the folder is the quiet second line");
        assert_eq!(found("review", &rows), ["in-b", NEW_INBOX]);
        assert_eq!(found("zzz", &rows), [NEW_INBOX], "a name that is not there can be made");
        assert_eq!(found("", &rows).len(), 4);
        assert_eq!(found("in-a", &rows)[0], "in-a", "the id is searchable too");
    }

    fn found(query: &str, items: &[SelectItem]) -> Vec<String> {
        rows(query, items).into_iter().map(|i| i.value.to_string()).collect()
    }

    #[test]
    fn a_value_that_names_no_listed_inbox_stays_shown_as_it_is() {
        let choices = choices_from_reply(&reply(), "local");
        assert_eq!(selected("in-b", "local", &choices).map(|i| i.label.to_string()), Some("Review me".to_owned()));
        assert_eq!(selected("local/in-b", "local", &choices).map(|i| i.value.to_string()), Some("in-b".to_owned()), "this machine's own prefix is the same inbox");
        let stray = selected("in-gone", "local", &choices).unwrap();
        assert_eq!((stray.value.as_ref(), stray.label.as_ref()), ("in-gone", "in-gone"));
        assert_eq!(selected("box/in-c", "local", &choices).unwrap().label.as_ref(), "box/in-c", "another machine's inbox is not listed here");
        assert_eq!(selected("  ", "local", &choices), None);
    }

    #[test]
    fn only_a_deliver_nodes_inbox_field_is_the_picker() {
        assert!(is_inbox_field("deliver", "inbox"));
        assert!(!is_inbox_field("deliver", "color"));
        assert!(!is_inbox_field("github", "inbox"));
    }
}
