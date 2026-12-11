//! How the list is sectioned: the Display popover's Group by and Show empty groups, and which
//! sections the person folded. A tab keeps them beside its query and mode, and a saved view keeps
//! the first two.

use std::collections::{BTreeMap, BTreeSet};

use crate::daemon::TaskGroups;

/// What the list groups by. The string form (`key`) is what tabs, views and ops store, so a later
/// group adds a variant and a string without changing what is saved.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Group {
    /// One tree, no sections.
    #[default]
    None,
    Status,
    /// Each epic is a section of the tasks under it.
    Epic,
    Repo,
    Machine,
    /// The session a task is assigned to.
    Session,
    /// One section per value of a tag namespace (`stage/review` is the value `review` of `stage`). The
    /// namespace is lowercase, as tags compare without case.
    Tag(String),
}

impl Group {
    /// The groups the Display popover lists before the tag namespaces, with their labels.
    pub const FIXED: [(Group, &'static str); 6] =
        [(Group::None, "None"), (Group::Status, "Status"), (Group::Epic, "Epic"), (Group::Repo, "Repo"), (Group::Machine, "Machine"), (Group::Session, "Session")];

    pub fn key(&self) -> String {
        match self {
            Group::None => "none".to_owned(),
            Group::Status => "status".to_owned(),
            Group::Epic => "epic".to_owned(),
            Group::Repo => "repo".to_owned(),
            Group::Machine => "machine".to_owned(),
            Group::Session => "session".to_owned(),
            Group::Tag(namespace) => format!("tag:{namespace}"),
        }
    }

    /// The group a stored string names; a string no group has (a later version's, a typo) is none.
    pub fn parse(key: &str) -> Group {
        Self::known(key).unwrap_or_default()
    }

    /// The group `key` names, or None when it is not a group. A tag group takes any namespace: a name
    /// with no `/`, since the namespace is what comes before a tag's first one.
    pub fn known(key: &str) -> Option<Group> {
        let key = key.trim();
        if let Some(namespace) = key.strip_prefix("tag:") {
            let namespace = namespace.trim();
            return (!namespace.is_empty() && !namespace.contains('/')).then(|| Group::Tag(namespace.to_lowercase()));
        }
        Self::FIXED.iter().find(|(group, _)| group.key() == key).map(|(group, _)| group.clone())
    }

    pub fn label(&self) -> String {
        match self {
            Group::Tag(namespace) => format!("Tag: {namespace}"),
            fixed => Self::FIXED.iter().find(|(g, _)| g == fixed).map_or("None", |(_, label)| label).to_owned(),
        }
    }

    /// The names `known` takes, for an error message.
    pub fn names() -> String {
        let fixed = Self::FIXED.iter().map(|(g, _)| g.key()).collect::<Vec<_>>().join(", ");
        format!("{fixed}, tag:<namespace>")
    }

    /// The stored form: none is not stored.
    pub fn stored(&self) -> Option<String> {
        (*self != Group::None).then(|| self.key())
    }
}

/// A tag split at its first `/`: the lowercase namespace and the value as written. A tag with no `/`,
/// or nothing on one side of it, belongs to no namespace.
pub fn split_tag(tag: &str) -> Option<(String, &str)> {
    let (namespace, value) = tag.split_once('/')?;
    let (namespace, value) = (namespace.trim(), value.trim());
    (!namespace.is_empty() && !value.is_empty()).then(|| (namespace.to_lowercase(), value))
}

/// The namespaces the tasks' tags use or a machine declares, by name, each with how many distinct
/// values (compared without case) it has: the Display popover's Tag namespace list.
pub fn namespaces<'a>(tags: impl IntoIterator<Item = &'a str>, declared: &TaskGroups) -> Vec<(String, usize)> {
    let mut found: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (namespace, values) in declared {
        found.entry(namespace.to_lowercase()).or_default().extend(values.iter().map(|v| v.value.to_lowercase()));
    }
    for (namespace, value) in tags.into_iter().filter_map(split_tag) {
        found.entry(namespace).or_default().insert(value.to_lowercase());
    }
    found.into_iter().map(|(namespace, values)| (namespace, values.len())).collect()
}

/// What a section's + puts on the task it makes, beyond the title: the composer holds it until the
/// task is created or the selection moves. Each field is the one thing its group stands for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Seed {
    pub status: Option<&'static str>,
    /// A tag, `stage/review`.
    pub tag: Option<String>,
    pub repo: Option<String>,
    pub machine: Option<String>,
    /// The session id as the daemon keeps it for a task: the new task is assigned to it.
    pub session: Option<String>,
    /// The epic the new task goes under.
    pub parent: Option<String>,
    /// What the composer's label says the task gets: "Done", "tag stage/review".
    pub note: Option<String>,
}

/// A column the list can sort by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SortBy {
    Title,
    Status,
    Tags,
    Parent,
    Session,
    Updated,
}

impl SortBy {
    pub const ALL: [SortBy; 6] = [SortBy::Title, SortBy::Status, SortBy::Tags, SortBy::Parent, SortBy::Session, SortBy::Updated];

    pub fn key(self) -> &'static str {
        match self {
            SortBy::Title => "title",
            SortBy::Status => "status",
            SortBy::Tags => "tags",
            SortBy::Parent => "parent",
            SortBy::Session => "session",
            SortBy::Updated => "updated",
        }
    }

    /// How the first click on its header sorts: times newest first, everything else A to Z.
    fn first_descending(self) -> bool {
        self == SortBy::Updated
    }
}

/// The list's order when the person picked a column: siblings sort by it at every level, so the tree and the
/// sections stay. None is the work order (`tree::work_order`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sort {
    pub by: SortBy,
    pub descending: bool,
}

impl Sort {
    /// The stored form: `title`, `updated:desc`.
    pub fn key(&self) -> String {
        if self.descending { format!("{}:desc", self.by.key()) } else { self.by.key().to_owned() }
    }

    /// The sort a stored string names; one no column has (a later version's, a typo) is no sort.
    pub fn parse(key: &str) -> Option<Sort> {
        let (by, descending) = match key.trim().strip_suffix(":desc") {
            Some(by) => (by, true),
            None => (key.trim(), false),
        };
        SortBy::ALL.into_iter().find(|s| s.key() == by).map(|by| Sort { by, descending })
    }

    /// What a click on `by`'s header makes of `current`: sort by it, then the other way, then back to the work order.
    pub fn clicked(current: Option<Sort>, by: SortBy) -> Option<Sort> {
        match current {
            Some(sort) if sort.by == by && sort.descending == by.first_descending() => Some(Sort { by, descending: !sort.descending }),
            Some(sort) if sort.by == by => None,
            _ => Some(Sort { by, descending: by.first_descending() }),
        }
    }
}

/// How a tab shows its list apart from the query and the segment.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Display {
    pub group: Group,
    /// Sections with no tasks show too, with the count left blank.
    pub show_empty: bool,
    /// Sections whose fold the person set, by section key (`status:done`), and whether it is folded.
    /// A section the person never touched is folded by `starts_folded`.
    pub folds: BTreeMap<String, bool>,
    /// The list's column sort. Like the folds, a tab keeps it and a saved view does not.
    pub sort: Option<Sort>,
}

impl Display {
    pub fn grouped(&self) -> bool {
        self.group != Group::None
    }

    pub fn folded(&self, key: &str) -> bool {
        self.folds.get(key).copied().unwrap_or_else(|| starts_folded(key))
    }

    /// Folds or opens a section. A fold that is back to where the section starts is not kept.
    pub fn set_folded(&mut self, key: &str, folded: bool) {
        if folded == starts_folded(key) {
            self.folds.remove(key);
        } else {
            self.folds.insert(key.to_owned(), folded);
        }
    }

    pub fn toggle_fold(&mut self, key: &str) {
        self.set_folded(key, !self.folded(key));
    }

    /// The display a Tasks pane's props keep, under the keys a page tab uses (`group`, `show_empty`, `folds`, `sort`).
    pub fn from_props(props: &serde_json::Value) -> Display {
        let folds = props["folds"].as_object().map(|f| f.iter().filter_map(|(k, v)| Some((k.clone(), v.as_bool()?))).collect()).unwrap_or_default();
        Display {
            group: props["group"].as_str().map(Group::parse).unwrap_or_default(),
            show_empty: props["show_empty"].as_bool().unwrap_or(false),
            folds,
            sort: props["sort"].as_str().and_then(Sort::parse),
        }
    }

    /// Writes the display into a Tasks pane's props, leaving out what is the default.
    pub fn write_props(&self, props: &mut serde_json::Value) {
        let Some(props) = props.as_object_mut() else { return };
        for key in ["group", "show_empty", "folds", "sort"] {
            props.remove(key);
        }
        if let Some(group) = self.group.stored() {
            props.insert("group".into(), group.into());
        }
        if self.show_empty {
            props.insert("show_empty".into(), true.into());
        }
        if !self.folds.is_empty() {
            props.insert("folds".into(), serde_json::json!(self.folds));
        }
        if let Some(sort) = self.sort {
            props.insert("sort".into(), sort.key().into());
        }
    }
}

/// Finished work starts out of the way.
fn starts_folded(key: &str) -> bool {
    matches!(key, "status:done" | "status:cancelled")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon::DeclaredValue;

    #[test]
    fn a_group_round_trips_through_its_string_and_an_unknown_one_is_none() {
        let tag = Group::Tag("stage".into());
        for group in Group::FIXED.iter().map(|(g, _)| g.clone()).chain([tag.clone()]) {
            assert_eq!(Group::parse(&group.key()), group);
        }
        assert_eq!(tag.key(), "tag:stage");
        assert_eq!(Group::parse("tag:Stage"), tag, "a namespace compares without case");
        assert_eq!(Group::known(" tag: stage "), Some(tag.clone()));
        assert_eq!(Group::parse("lane"), Group::None, "a later version's group reads as none");
        assert_eq!((Group::known("tag:"), Group::known("tag:a/b"), Group::known("tag"), Group::known("lane")), (None, None, None, None));
        assert_eq!(Group::known(" status "), Some(Group::Status));
        assert_eq!((Group::None.stored(), Group::Status.stored().as_deref(), tag.stored().as_deref()), (None, Some("status"), Some("tag:stage")));
        assert_eq!(Group::names(), "none, status, epic, repo, machine, session, tag:<namespace>");
    }

    #[test]
    fn a_panes_props_keep_the_display_and_leave_out_the_default() {
        let display = Display { group: Group::Tag("stage".into()), show_empty: true, folds: [("status:done".to_owned(), false)].into(), sort: Some(Sort { by: SortBy::Updated, descending: true }) };
        let mut props = serde_json::json!({ "scope": "session:c-1", "group": "status" });
        display.write_props(&mut props);
        assert_eq!(props, serde_json::json!({ "scope": "session:c-1", "group": "tag:stage", "show_empty": true, "folds": { "status:done": false }, "sort": "updated:desc" }));
        assert_eq!(Display::from_props(&props), display);
        Display::default().write_props(&mut props);
        assert_eq!(props, serde_json::json!({ "scope": "session:c-1" }), "the default writes nothing");
        assert_eq!(Display::from_props(&props), Display::default());
    }

    #[test]
    fn a_sort_round_trips_through_its_string_and_an_unknown_one_is_no_sort() {
        for by in SortBy::ALL {
            for descending in [false, true] {
                let sort = Sort { by, descending };
                assert_eq!(Sort::parse(&sort.key()), Some(sort));
            }
        }
        assert_eq!(Sort { by: SortBy::Title, descending: false }.key(), "title");
        assert_eq!((Sort::parse("priority"), Sort::parse(""), Sort::parse(":desc")), (None, None, None));
    }

    #[test]
    fn a_header_click_sorts_then_reverses_then_goes_back_to_the_work_order() {
        let title = Sort::clicked(None, SortBy::Title);
        assert_eq!(title, Some(Sort { by: SortBy::Title, descending: false }), "text starts A to Z");
        let reversed = Sort::clicked(title, SortBy::Title);
        assert_eq!(reversed, Some(Sort { by: SortBy::Title, descending: true }));
        assert_eq!(Sort::clicked(reversed, SortBy::Title), None);
        let updated = Sort::clicked(None, SortBy::Updated);
        assert_eq!(updated, Some(Sort { by: SortBy::Updated, descending: true }), "times start newest first");
        assert_eq!(Sort::clicked(updated, SortBy::Updated), Some(Sort { by: SortBy::Updated, descending: false }));
        assert_eq!(Sort::clicked(reversed, SortBy::Status), Some(Sort { by: SortBy::Status, descending: false }), "another column starts over");
    }

    #[test]
    fn a_namespace_is_what_comes_before_a_tags_first_slash() {
        assert_eq!(split_tag("Stage/Review"), Some(("stage".to_owned(), "Review")));
        assert_eq!(split_tag("a/b/c"), Some(("a".to_owned(), "b/c")));
        assert_eq!((split_tag("ui"), split_tag("/x"), split_tag("x/")), (None, None, None));
    }

    #[test]
    fn the_popover_lists_the_namespaces_the_tags_use_with_their_distinct_values() {
        let tags = ["stage/review", "Stage/Review", "stage/doing", "area/ui", "area/ui/deep", "ui", "orchestrator"];
        let none = TaskGroups::new();
        assert_eq!(namespaces(tags, &none), [("area".to_owned(), 2), ("stage".to_owned(), 2)], "values compare without case; a tag with no slash has no namespace");
        assert!(namespaces(["ui"], &none).is_empty());
    }

    #[test]
    fn a_declared_namespace_is_listed_with_no_task_and_its_values_join_the_count() {
        let value = |v: &str| DeclaredValue { value: v.to_owned(), label: None };
        let declared: TaskGroups = [("stage".to_owned(), vec![value("todo"), value("doing"), value("review")]), ("lane".to_owned(), vec![value("a")])].into();
        assert_eq!(
            namespaces(["Stage/Review", "stage/blocked", "area/ui"], &declared),
            [("area".to_owned(), 1), ("lane".to_owned(), 1), ("stage".to_owned(), 4)],
            "lane has no task; stage counts the declared values and the one undeclared value"
        );
    }

    #[test]
    fn done_and_cancelled_start_folded_and_a_toggle_keeps_only_what_differs() {
        let mut display = Display { group: Group::Status, ..Display::default() };
        assert_eq!([display.folded("status:in_progress"), display.folded("status:open"), display.folded("status:done"), display.folded("status:cancelled")], [false, false, true, true]);
        display.toggle_fold("status:done");
        display.toggle_fold("status:open");
        assert_eq!((display.folded("status:done"), display.folded("status:open")), (false, true));
        assert_eq!(display.folds.len(), 2);
        display.toggle_fold("status:done");
        display.set_folded("status:open", false);
        assert!(display.folds.is_empty(), "back at the starting fold: nothing to keep");
    }
}
