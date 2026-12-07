//! Every word the Drive pane shows for its grouping of documents: what one group is called and
//! what the four kinds of group are called.
//!
//! The naming is pending (Hayden, approval #27: "project", "scope" or "space"). Change it here
//! and nowhere else. Identifiers, op names and ids keep the word "project".

use super::data::ProjectKind;

const NOUN: &str = "project";

const REPOS: &str = "Repos";
const WORKSPACES: &str = "Workspaces";
const SHARED: &str = "Shared";
const PERSONAL: &str = "Personal";

pub fn pick_placeholder() -> String {
    format!("Pick a {NOUN}")
}

pub fn search_placeholder() -> String {
    format!("Search {NOUN}s")
}

pub fn none_yet() -> String {
    format!("No Drive {NOUN}s yet")
}

/// What the tree says when the Drive has none.
pub fn none_yet_explained() -> String {
    format!("No Drive {NOUN}s yet. Documents agents write under the Drive folder show here.")
}

pub fn empty_tree() -> String {
    format!("No documents in this {NOUN}")
}

pub fn group_label(kind: ProjectKind) -> &'static str {
    match kind {
        ProjectKind::Repo => REPOS,
        ProjectKind::Workspace => WORKSPACES,
        ProjectKind::Shared => SHARED,
        ProjectKind::Personal => PERSONAL,
    }
}
