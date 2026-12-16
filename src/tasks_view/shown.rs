//! What the page draws, worked out when something changes and not on each frame: a store holds thousands of tasks, and
//! the page draws again for each hover and key.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;

use gpui::{App, Context};
use serde_json::Value;

use super::group::Display;
use super::query::{self, Query};
use super::tree::{self, BoardColumn, Line, Segment};
use super::{Mode, TasksView, extra_completes, filters, linked_machines};
use crate::daemon::{self, TaskGroups};

#[cfg(test)]
thread_local! {
    pub(crate) static BUILT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Everything the lists below are made from. The records themselves count by their store's change counter.
#[derive(PartialEq)]
struct From {
    tasks: u64,
    sessions: u64,
    declared: TaskGroups,
    linked: Vec<String>,
    query: Query,
    mode: Mode,
    segment: Segment,
    display: Display,
    collapsed: HashSet<String>,
}

#[derive(Clone, Default)]
pub(super) struct Shown {
    from: Option<Rc<From>>,
    pub loaded: bool,
    pub items: Rc<BTreeMap<String, Value>>,
    pub counts: [usize; 4],
    pub progress: Rc<HashMap<String, (usize, usize)>>,
    /// The list's lines, in list mode.
    pub lines: Rc<Vec<Line>>,
    /// The board's columns, in board mode.
    pub columns: Rc<Vec<BoardColumn>>,
}

impl TasksView {
    pub(super) fn query_now(&self, cx: &App) -> Query {
        query::parse(&self.query_text(cx))
    }

    /// Brings `shown`, `sessions` and `declared` up to date and answers `shown`.
    pub(super) fn refresh_shown(&mut self, cx: &mut Context<Self>) -> Shown {
        let seen = self.shown.from.clone();
        let (loaded, tasks, items) = daemon::with_tasks(|t| (t.loaded, t.changes, (seen.as_ref().map(|s| s.tasks) != Some(t.changes)).then(|| t.items.clone())));
        let (sessions, records) = daemon::with_sessions(|s| (s.changes, (seen.as_ref().map(|seen| seen.sessions) != Some(s.changes)).then(|| s.items.clone())));
        self.shown.loaded = loaded;
        if let Some(items) = items {
            self.shown.items = Rc::new(items);
        }
        if let Some(records) = records {
            self.sessions = records;
        }
        self.declared = daemon::task_groups();
        let from = From {
            tasks,
            sessions,
            declared: self.declared.clone(),
            linked: linked_machines().iter().filter_map(|m| m["name"].as_str().map(str::to_owned)).collect(),
            query: self.query_now(cx),
            mode: self.mode,
            segment: self.segment,
            display: self.display.clone(),
            collapsed: self.collapsed.clone(),
        };
        if seen.as_deref() == Some(&from) {
            return self.shown.clone();
        }
        #[cfg(test)]
        BUILT.set(BUILT.get() + 1);
        let items = &self.shown.items;
        self.shown.counts = tree::segment_counts(items, &from.query);
        self.shown.progress = Rc::new(tree::progress(items));
        (self.shown.lines, self.shown.columns) = match self.mode {
            Mode::List => (Rc::new(tree::lines(items, self.segment, &from.query, &self.collapsed, &self.display, &self.sessions, &self.declared)), Rc::default()),
            Mode::Board => (Rc::default(), Rc::new(tree::board_columns(items, self.segment, &from.query, &self.display, &self.sessions, &self.declared))),
        };
        let fields = filters::fields(items, &from.linked, &from.query);
        self.query.update(cx, |q, cx| q.set_fields(fields, extra_completes(), cx));
        self.shown.from = Some(Rc::new(from));
        self.shown.clone()
    }
}
