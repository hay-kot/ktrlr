//! The tasks guests of a share read: those of the shared session (`TaskStore::session_tree`), or none. The host sends them without being asked,
//! so a guest never names a task. The rule runs again under the state lock on every task write (`tasks_changed`), and the timer sends what
//! moved. Only ids wait in a guest's queue: its writer takes the text from here at the moment it sends, so a task that left the set, or
//! tasks that were switched off, do not go out from a queue.

use std::collections::{BTreeSet, HashMap};
use std::sync::Mutex;

use ::share::wire::{HostMsg, MAX_TASK_COMMENT_BYTES, MAX_TASK_COMMENTS, MAX_TASK_TEXT_BYTES, MAX_TASKS, TaskComment, TaskRef, TaskState, clean_task_text};
use ktrlr_ops::agent::share::ShareGuestState;
use ktrlr_tasks::{Comment, SessionTree, Status};

use super::{Hosted, Shares};
use crate::{State, lock};

/// The most one task frame takes, in bytes of JSON. The oldest comments give way.
const TASK_BUDGET: usize = 256 * 1024;

/// The most the texts and comments of one share take, in bytes of JSON. A task past it goes with its title and state alone.
const SHARE_BUDGET: usize = 2 * 1024 * 1024;

/// The tasks of one share. The daemon's state and the writer of each guest hold it.
#[derive(Default)]
pub(crate) struct SharedTasks {
    held: Mutex<Held>,
}

#[derive(Default)]
struct Held {
    on: bool,
    /// The share's id of each task in the set, by the store's. A task that comes back gets a new one.
    ids: HashMap<String, String>,
    shown: Shown,
    /// What changed since the guests were last told.
    untold: BTreeSet<TaskFrame>,
}

/// A frame about the tasks, named and not yet read. The list goes first.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum TaskFrame {
    List,
    Task(String),
}

#[derive(Default)]
struct Shown {
    list: Option<HostMsg>,
    /// By the share's id.
    tasks: HashMap<String, HostMsg>,
}

fn size_of(msg: &impl serde::Serialize) -> usize {
    serde_json::to_vec(msg).map_or(usize::MAX, |json| json.len())
}

/// What guests see of `tree`. Each frame is built field by field, so a field the store gains does not go over until someone adds it here.
fn shown(tree: &SessionTree, mut comments_of: impl FnMut(&str) -> Vec<Comment>, ids: &mut HashMap<String, String>) -> Shown {
    // Parents come first, so a cut list never loses the parent of a task it keeps.
    let kept = &tree.items[..tree.items.len().min(MAX_TASKS)];
    let mut before = std::mem::take(ids);
    for item in kept {
        let id = before.remove(&item.id).unwrap_or_else(|| ktrlr_kernel::random_id("k-"));
        ids.insert(item.id.clone(), id);
    }
    let mut list = Vec::with_capacity(kept.len());
    let mut tasks = HashMap::with_capacity(kept.len());
    let mut left = SHARE_BUDGET;
    for item in kept {
        let id = ids[&item.id].clone();
        let parent = ids.get(&item.parent_id).cloned();
        let epic = if parent.is_none() { tree.titles_above.get(&item.epic_id).cloned() } else { None };
        let state = match item.status {
            Status::Open => TaskState::Open,
            Status::InProgress => TaskState::InProgress,
            Status::Done => TaskState::Done,
            Status::Cancelled => TaskState::Cancelled,
        };
        list.extend(TaskRef { id: id.clone(), parent, title: item.title.clone(), state, epic }.cleaned());
        let whole = task_frame(&id, &item.desc, &comments_of(&item.id));
        let size = size_of(&whole);
        let frame = if size <= left {
            left -= size;
            whole
        } else {
            HostMsg::Task { id: id.clone(), text: String::new(), comments: Vec::new(), earlier: 0, cut: true }
        };
        tasks.insert(id, frame);
    }
    Shown { list: Some(HostMsg::Tasks { tasks: list, left_out: tree.items.len() - kept.len() }), tasks }
}

fn task_frame(id: &str, desc: &str, comments: &[Comment]) -> HostMsg {
    let (text, mut cut) = clean_task_text(desc, MAX_TASK_TEXT_BYTES);
    let mut size = size_of(&text);
    let mut newest_first = Vec::new();
    for comment in comments.iter().rev().take(MAX_TASK_COMMENTS) {
        let (text, short) = clean_task_text(&comment.message, MAX_TASK_COMMENT_BYTES);
        let sent = TaskComment { text, at: u64::try_from(comment.created_at.0 / 1_000_000).unwrap_or(0) };
        size += size_of(&sent) + 1;
        if size > TASK_BUDGET {
            break;
        }
        cut |= short;
        newest_first.push(sent);
    }
    newest_first.reverse();
    HostMsg::Task { id: id.to_owned(), text, earlier: comments.len() - newest_first.len(), comments: newest_first, cut }
}

impl SharedTasks {
    pub(super) fn on(&self) -> bool {
        lock(&self.held).on
    }

    /// Switches the tasks. Off forgets everything, so on again makes new ids. The caller fills them in with `refresh`.
    pub(super) fn switch(&self, on: bool) -> bool {
        let mut held = lock(&self.held);
        if held.on == on {
            return false;
        }
        *held = Held { on, ..Held::default() };
        true
    }

    /// Takes in what the store has now. Nothing happens while the tasks are off.
    fn refresh(&self, tree: &SessionTree, comments_of: impl FnMut(&str) -> Vec<Comment>) {
        let mut held = lock(&self.held);
        if !held.on {
            return;
        }
        let held = &mut *held;
        let now = shown(tree, comments_of, &mut held.ids);
        if now.list != held.shown.list {
            held.untold.insert(TaskFrame::List);
        }
        held.untold.extend(now.tasks.iter().filter(|(id, frame)| held.shown.tasks.get(*id) != Some(frame)).map(|(id, _)| TaskFrame::Task(id.clone())));
        held.shown = now;
    }

    /// The frame as it is at this moment. None for a task that left the set and while the tasks are off.
    pub(super) fn read(&self, frame: &TaskFrame) -> Option<HostMsg> {
        let held = lock(&self.held);
        match frame {
            TaskFrame::List => held.shown.list.clone(),
            TaskFrame::Task(id) => held.shown.tasks.get(id).cloned(),
        }
    }

    fn all(&self) -> Vec<TaskFrame> {
        let held = lock(&self.held);
        held.shown.list.iter().map(|_| TaskFrame::List).chain(held.shown.tasks.keys().cloned().map(TaskFrame::Task)).collect()
    }

    fn take_untold(&self) -> Vec<TaskFrame> {
        std::mem::take(&mut lock(&self.held).untold).into_iter().collect()
    }
}

impl Hosted {
    /// The tasks, for a guest that was let in, came back or fell behind.
    pub(super) fn tell_tasks_to(&self, out: &super::gateway::Outbox) {
        let all = self.tasks.all();
        if !all.is_empty() {
            out.push_tasks(self.tasks.clone(), all);
        }
    }

    fn tell_moved_tasks(&self) {
        let moved = self.tasks.take_untold();
        if moved.is_empty() {
            return;
        }
        for guest in self.guests.iter().filter(|g| g.state == ShareGuestState::Allowed) {
            if let Some(out) = &guest.out {
                out.push_tasks(self.tasks.clone(), moved.clone());
            }
        }
    }
}

impl Shares {
    /// Sends the guests what task writes changed since the last call. The timer calls it, so a burst of writes is one round of frames.
    pub(super) fn tell_moved_tasks(&self) {
        self.active().for_each(Hosted::tell_moved_tasks);
    }
}

/// A task of this machine changed: every share that shows tasks applies the rule again, before the state lock is let go.
pub(crate) fn tasks_changed(state: &mut State) {
    let State { tasks, shares, .. } = state;
    for hosted in shares.active().filter(|hosted| hosted.tasks.on()) {
        let tree = tasks.session_tree(&hosted.session).unwrap_or_else(|e| {
            // Without an answer nobody knows what still belongs to the session, so guests see no task until the next write.
            tracing::warn!(error = %e, share = %hosted.id, "cannot read the tasks of a share");
            SessionTree::default()
        });
        hosted.tasks.refresh(&tree, |id| tasks.comments(id).unwrap_or_default());
    }
}

#[cfg(test)]
mod tests {
    use ktrlr_tasks::{ItemType, ItemUpdate, NewItem, TaskStore};
    use serde_json::json;

    use super::*;

    fn add(store: &mut TaskStore, title: &str, desc: &str, parent: Option<&str>, session: &str) -> String {
        let kind = if parent.is_some() { ItemType::Task } else { ItemType::Epic };
        let new = NewItem {
            kind,
            title: title.into(),
            desc: desc.into(),
            parent_id: parent.map(Into::into),
            repo: "secret/repo".into(),
            tags: vec!["secret-tag".into()],
            session_id: session.into(),
            props: json!({"secret.prop": "secret-prop"}).as_object().unwrap().clone(),
        };
        store.create(new).unwrap().0.id
    }

    fn look(shared: &SharedTasks, store: &TaskStore) {
        shared.refresh(&store.session_tree("s-1").unwrap(), |id| store.comments(id).unwrap());
    }

    fn switched_on(store: &TaskStore) -> SharedTasks {
        let shared = SharedTasks::default();
        assert!(shared.switch(true));
        look(&shared, store);
        shared
    }

    fn listed(shared: &SharedTasks) -> Vec<TaskRef> {
        match shared.read(&TaskFrame::List) {
            Some(HostMsg::Tasks { tasks, .. }) => tasks,
            other => panic!("a list, got {other:?}"),
        }
    }

    fn everything(shared: &SharedTasks) -> String {
        shared.all().iter().map(|frame| serde_json::to_string(&shared.read(frame).unwrap()).unwrap()).collect()
    }

    #[test]
    fn only_the_titles_texts_states_and_comments_of_the_sessions_tasks_cross() {
        let mut store = TaskStore::open_in_memory().unwrap();
        let epic = add(&mut store, "Checkout", "secret epic text", None, "");
        let parent = add(&mut store, "secret parent", "", Some(&epic), "");
        let mine = add(&mut store, "Address form", "The fields.", Some(&parent), "s-1");
        let below = add(&mut store, "Fields", "", Some(&mine), "s-secret");
        let sibling = add(&mut store, "secret sibling", "", Some(&parent), "s-secret");
        store.comment(&epic, "secret epic comment", Default::default()).unwrap();
        let comment = store.comment(&mine, "Looks good", json!({"secret.by": "secret-person"}).as_object().unwrap().clone()).unwrap().0;
        store.update(&mine, ItemUpdate { add_blocker: Some(sibling.clone()), ..Default::default() }).unwrap();

        let shared = switched_on(&store);
        let list = listed(&shared);
        assert_eq!(
            list.iter().map(|t| (t.title.as_str(), t.epic.as_deref(), t.parent.as_deref())).collect::<Vec<_>>(),
            [("Address form", Some("Checkout"), None), ("Fields", None, Some(list[0].id.as_str()))]
        );
        let Some(HostMsg::Task { text, comments, .. }) = shared.read(&TaskFrame::Task(list[0].id.clone())) else { panic!("a task") };
        assert_eq!((text.as_str(), comments[0].text.as_str()), ("The fields.", "Looks good"));

        let sent = everything(&shared);
        for never in ["secret", "s-1", "local", &epic, &parent, &mine, &below, &sibling, &comment.id] {
            assert!(!sent.contains(never), "{never:?} went over: {sent}");
        }
    }

    #[test]
    fn a_task_that_leaves_the_set_is_gone_also_for_a_frame_that_waits_in_a_queue() {
        let mut store = TaskStore::open_in_memory().unwrap();
        let epic = add(&mut store, "Epic", "", None, "");
        let mine = add(&mut store, "Mine", "words", Some(&epic), "s-1");
        let shared = switched_on(&store);
        let id = listed(&shared)[0].id.clone();
        let waits = TaskFrame::Task(id.clone());
        assert!(shared.read(&waits).is_some());

        store.update(&mine, ItemUpdate { session_id: Some("s-2".into()), ..Default::default() }).unwrap();
        look(&shared, &store);
        assert_eq!((shared.read(&waits), listed(&shared)), (None, Vec::new()));

        store.update(&mine, ItemUpdate { session_id: Some("s-1".into()), ..Default::default() }).unwrap();
        look(&shared, &store);
        assert_ne!(listed(&shared)[0].id, id, "it comes back as another task");
    }

    #[test]
    fn switching_off_empties_what_waits_and_on_again_makes_new_ids() {
        let mut store = TaskStore::open_in_memory().unwrap();
        add(&mut store, "Mine", "words", None, "s-1");
        let shared = SharedTasks::default();
        look(&shared, &store);
        assert!(shared.all().is_empty() && shared.read(&TaskFrame::List).is_none(), "off until someone switches them on");

        let shared = switched_on(&store);
        let waiting = shared.all();
        assert_eq!(waiting.len(), 2);
        assert!(shared.switch(false) && !shared.switch(false));
        look(&shared, &store);
        assert!(waiting.iter().all(|frame| shared.read(frame).is_none()) && shared.take_untold().is_empty());
        assert!(shared.switch(true));
        look(&shared, &store);
        assert!(shared.read(&waiting[1]).is_none(), "an id of before the switch names nothing");
    }

    #[test]
    fn a_change_tells_only_what_moved() {
        let mut store = TaskStore::open_in_memory().unwrap();
        let epic = add(&mut store, "Epic", "", None, "s-1");
        let task = add(&mut store, "Task", "", Some(&epic), "");
        let shared = switched_on(&store);
        assert_eq!(shared.take_untold().len(), 3);
        look(&shared, &store);
        assert!(shared.take_untold().is_empty(), "nothing moved");
        let id = listed(&shared).into_iter().find(|t| t.title == "Task").unwrap().id;

        store.comment(&task, "hi", Default::default()).unwrap();
        look(&shared, &store);
        assert_eq!(shared.take_untold(), [TaskFrame::Task(id)]);
        store.update(&task, ItemUpdate { status: Some(Status::Done), ..Default::default() }).unwrap();
        look(&shared, &store);
        assert_eq!(shared.take_untold(), [TaskFrame::List]);
        store.update(&task, ItemUpdate { add_tags: vec!["x".into()], ..Default::default() }).unwrap();
        look(&shared, &store);
        assert!(shared.take_untold().is_empty(), "a tag is nothing a guest hears of");
    }

    #[test]
    fn a_huge_task_and_a_huge_set_stay_inside_their_limits() {
        let mut store = TaskStore::open_in_memory().unwrap();
        let epic = add(&mut store, "Epic", &"\"".repeat(MAX_TASK_TEXT_BYTES + 1), None, "s-1");
        for n in 0..MAX_TASK_COMMENTS + 5 {
            store.comment(&epic, &format!("{n} {}", "\"".repeat(MAX_TASK_COMMENT_BYTES)), Default::default()).unwrap();
        }
        let shared = switched_on(&store);
        let frame = shared.read(&TaskFrame::Task(listed(&shared)[0].id.clone())).unwrap();
        assert!(size_of(&frame) <= TASK_BUDGET + 200, "{}", size_of(&frame));
        let HostMsg::Task { comments, earlier, cut, .. } = frame else { panic!("a task") };
        assert!(cut && !comments.is_empty() && comments.len() + earlier == MAX_TASK_COMMENTS + 5);
        assert!(comments.last().unwrap().text.starts_with(&format!("{} ", MAX_TASK_COMMENTS + 4)), "the newest stay");

        for n in 0..MAX_TASKS + 3 {
            add(&mut store, &format!("t{n}"), &"x".repeat(8 * 1024), Some(&epic), "");
        }
        look(&shared, &store);
        let Some(HostMsg::Tasks { tasks, left_out }) = shared.read(&TaskFrame::List) else { panic!("a list") };
        assert_eq!((tasks.len(), left_out), (MAX_TASKS, 4));
        let frames: Vec<HostMsg> = tasks.iter().map(|t| shared.read(&TaskFrame::Task(t.id.clone())).unwrap()).collect();
        assert!(frames.iter().map(size_of).sum::<usize>() < SHARE_BUDGET + MAX_TASKS * 100);
        assert!(matches!(frames.last().unwrap(), HostMsg::Task { text, cut: true, .. } if text.is_empty()), "past the budget a task has its title and state");
    }
}
