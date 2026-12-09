//! How the list is sectioned: the Display popover's Group by and Show empty groups, and which
//! sections the person folded. A tab keeps them beside its query and mode, and a saved view keeps
//! the first two.

use std::collections::BTreeMap;

/// What the list groups by. The string form (`key`) is what tabs, views and ops store, so a later
/// group (`tag:<namespace>`, `repo`) adds a variant and a string without changing what is saved.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Group {
    /// One tree, no sections.
    #[default]
    None,
    Status,
}

impl Group {
    /// The groups the Display popover offers, with their labels.
    pub const ALL: [(Group, &'static str); 2] = [(Group::None, "None"), (Group::Status, "Status")];

    pub fn key(&self) -> String {
        match self {
            Group::None => "none",
            Group::Status => "status",
        }
        .to_owned()
    }

    /// The group a stored string names; a string no group has (a later version's, a typo) is none.
    pub fn parse(key: &str) -> Group {
        Self::known(key).unwrap_or_default()
    }

    /// The group `key` names, or None when it is not a group.
    pub fn known(key: &str) -> Option<Group> {
        match key.trim() {
            "none" => Some(Group::None),
            "status" => Some(Group::Status),
            _ => None,
        }
    }

    pub fn label(&self) -> &'static str {
        Self::ALL.iter().find(|(g, _)| g == self).map_or("None", |(_, label)| label)
    }

    /// The names `known` takes, for an error message.
    pub fn names() -> String {
        Self::ALL.iter().map(|(g, _)| g.key()).collect::<Vec<_>>().join(", ")
    }

    /// The stored form: none is not stored.
    pub fn stored(&self) -> Option<String> {
        (*self != Group::None).then(|| self.key())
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
}

/// Finished work starts out of the way.
fn starts_folded(key: &str) -> bool {
    matches!(key, "status:done" | "status:cancelled")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_group_round_trips_through_its_string_and_an_unknown_one_is_none() {
        for (group, _) in Group::ALL {
            assert_eq!(Group::parse(&group.key()), group);
        }
        assert_eq!(Group::parse("tag:stage"), Group::None, "a later version's group reads as none");
        assert_eq!(Group::known("tag:stage"), None);
        assert_eq!(Group::known(" status "), Some(Group::Status));
        assert_eq!((Group::None.stored(), Group::Status.stored().as_deref()), (None, Some("status")));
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
