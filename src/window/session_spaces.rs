//! The window's side of the session space converter (`crate::session_spaces`): it gathers the facts the rules read and
//! applies what they change on every path that brings new facts (daemon session events, documents read at start, after
//! a reconnect or another screen's write, and machines that come and go).

use std::collections::HashSet;

use gpui::{Context, Window};

use super::AppWindow;

impl AppWindow {
    /// Runs the converter after the daemon's sessions changed, and writes what it changed at once: a mark that sat
    /// unwritten would read as this screen's own edit when another screen's write arrives.
    pub(super) fn converge_sessions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.converge_model() {
            self.sync(window, cx);
            self.flush_documents(false, window, cx);
        }
    }

    /// Runs the converter over the model; true when it changed. The caller syncs and writes.
    pub(super) fn converge_model(&mut self) -> bool {
        let machines: HashSet<Option<String>> = self.model.spaces.iter().map(|s| s.machine.clone()).collect();
        let writable = machines.iter().filter(|m| self.documents.get(m.as_deref().unwrap_or("")).is_some_and(|s| s.available)).cloned().collect();
        let holding = self.pending_space.iter().map(|(id, _)| id.clone()).collect();
        let model = &mut self.model;
        let (changed, removed) = crate::daemon::with_sessions(|d| {
            let current = machines.iter().filter(|m| d.current(m.as_deref())).cloned().collect();
            crate::session_spaces::converge(model, &crate::session_spaces::Rows { items: &d.items, current, writable, holding })
        });
        self.pruned_sessions.extend(removed);
        changed
    }
}
