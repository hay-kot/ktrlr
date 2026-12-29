//! The tasks guests of a share read: those of the shared session (`TaskStore::session_tree`), or none. The host sends them without being asked,
//! so a guest never names a task.
//!
//! The rule runs again on every task write (`tasks_changed`), under the state lock, so it reads only what decides who is in the set and what
//! the list shows. The words of a task that moved are read after it, one task at a time, by the thread of `start_worker`.
//!
//! Only ids wait in a guest's queue: its writer takes the text from here at the moment it sends, so a task that left the set, or tasks that
//! were switched off, do not go out from a queue.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, mpsc};

use ::share::wire::{HostMsg, MAX_TASK_COMMENT_BYTES, MAX_TASK_COMMENTS, MAX_TASK_TEXT_BYTES, MAX_TASKS, TaskComment, TaskRef, TaskState, clean_task_text};
use ktrlr_ops::agent::share::ShareGuestState;
use ktrlr_tasks::{Change, ItemWords, Status, TaskError, TreeItem};

use super::{Hosted, Shares};
use crate::{Inner, State, lock};

/// The most one task frame takes, in bytes of JSON. The oldest comments give way.
const TASK_BUDGET: usize = 256 * 1024;

/// The most the texts and comments of one share take, in bytes of JSON. A task that does not fit goes with its title and state alone.
const SHARE_BUDGET: usize = 2 * 1024 * 1024;

/// The tasks of one share. The daemon's state, the worker and the writer of each guest hold it.
#[derive(Default)]
pub(crate) struct SharedTasks {
    held: Mutex<Held>,
}

#[derive(Default)]
struct Held {
    on: bool,
    /// The set as the store had it last.
    tree: Vec<TreeItem>,
    /// The share's id of each task in the set, by the store's. A task that comes back gets a new one.
    ids: HashMap<String, String>,
    list: Option<HostMsg>,
    /// The frame of each task whose words were read, by the share's id, with its size.
    texts: HashMap<String, (HostMsg, usize)>,
    /// The tasks whose words must be read, by the store's id. Until then guests keep the words of before.
    stale: HashSet<String>,
    /// What changed since the guests were last told.
    untold: BTreeSet<TaskFrame>,
}

/// A frame about the tasks, named and not yet read. The list goes first.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum TaskFrame {
    List,
    Task(String),
}

fn size_of(msg: &impl serde::Serialize) -> usize {
    serde_json::to_vec(msg).map_or(usize::MAX, |json| json.len())
}

/// The list guests get. Each entry is built field by field, so a field the store gains does not go over until someone adds it here.
fn list_of(tree: &[TreeItem], ids: &HashMap<String, String>) -> HostMsg {
    let entry = |item: &TreeItem| {
        let parent = ids.get(&item.parent_id).cloned();
        let epic = if parent.is_none() { item.epic_title.clone() } else { None };
        let state = match item.status {
            Status::Open => TaskState::Open,
            Status::InProgress => TaskState::InProgress,
            Status::Done => TaskState::Done,
            Status::Cancelled => TaskState::Cancelled,
        };
        TaskRef { id: ids.get(&item.id)?.clone(), parent, title: item.title.clone(), state, epic }.cleaned()
    };
    let tasks: Vec<TaskRef> = tree.iter().filter_map(entry).collect();
    HostMsg::Tasks { left_out: tree.len() - tasks.len(), tasks }
}

fn task_frame(id: &str, words: &ItemWords) -> HostMsg {
    let (text, mut cut) = clean_task_text(&words.desc, MAX_TASK_TEXT_BYTES);
    let mut size = size_of(&text);
    let mut newest_first = Vec::new();
    for (message, at) in words.comments.iter().rev() {
        let (text, short) = clean_task_text(message, MAX_TASK_COMMENT_BYTES);
        let sent = TaskComment { text, at: u64::try_from(at.0 / 1_000_000).unwrap_or(0) };
        size += size_of(&sent) + 1;
        if size > TASK_BUDGET {
            break;
        }
        cut |= short;
        newest_first.push(sent);
    }
    newest_first.reverse();
    HostMsg::Task { id: id.to_owned(), text, earlier: words.total.saturating_sub(newest_first.len()), comments: newest_first, cut }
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

    /// Takes in the set as the store has it now, and which of its tasks have a new comment. Nothing happens while the tasks are off.
    fn refresh(&self, tree: Vec<TreeItem>, commented: &[&str]) {
        let mut held = lock(&self.held);
        if !held.on {
            return;
        }
        let held = &mut *held;
        held.stale.extend(commented.iter().filter(|id| held.ids.contains_key(**id)).map(|id| (*id).to_owned()));
        if held.list.is_some() && held.tree == tree {
            return;
        }
        // Parents come first, so a cut list never loses the parent of a task it keeps.
        let kept = &tree[..tree.len().min(MAX_TASKS)];
        let before: HashMap<&str, &TreeItem> = held.tree.iter().map(|item| (item.id.as_str(), item)).collect();
        let mut ids = HashMap::with_capacity(kept.len());
        for item in kept {
            let known = held.ids.remove(&item.id);
            if known.is_none() || before.get(item.id.as_str()).is_none_or(|before| before.updated_at != item.updated_at) {
                held.stale.insert(item.id.clone());
            }
            ids.insert(item.id.clone(), known.unwrap_or_else(|| ktrlr_kernel::random_id("k-")));
        }
        for gone in held.ids.values() {
            held.texts.remove(gone);
            held.untold.remove(&TaskFrame::Task(gone.clone()));
        }
        held.stale.retain(|id| ids.contains_key(id));
        held.ids = ids;
        let list = Some(list_of(&tree, &held.ids));
        if list != held.list {
            held.list = list;
            held.untold.insert(TaskFrame::List);
        }
        held.tree = tree;
    }

    /// The next task whose words must be read, in the order of the list: the store's id and the share's.
    fn take_stale(&self) -> Option<(String, String)> {
        let mut held = lock(&self.held);
        let next = held.tree.iter().map(|item| &item.id).find(|id| held.stale.contains(*id))?.clone();
        held.stale.remove(&next);
        let id = held.ids.get(&next)?.clone();
        Some((next, id))
    }

    /// Takes in a frame whose words were read a moment ago. A task that left the set meanwhile stays out.
    fn put(&self, id: String, mut frame: HostMsg) {
        let mut held = lock(&self.held);
        if !held.ids.values().any(|known| *known == id) {
            return;
        }
        let mut size = size_of(&frame);
        let others: usize = held.texts.iter().filter(|(other, _)| **other != id).map(|(_, (_, size))| size).sum();
        if others + size > SHARE_BUDGET {
            frame = HostMsg::Task { id: id.clone(), text: String::new(), comments: Vec::new(), earlier: 0, cut: true };
            size = 0;
        }
        if held.texts.get(&id).is_none_or(|(before, _)| *before != frame) {
            held.untold.insert(TaskFrame::Task(id.clone()));
            held.texts.insert(id, (frame, size));
        }
    }

    /// The frame as it is at this moment. None for a task that left the set and while the tasks are off.
    pub(super) fn read(&self, frame: &TaskFrame) -> Option<HostMsg> {
        let held = lock(&self.held);
        match frame {
            TaskFrame::List => held.list.clone(),
            TaskFrame::Task(id) => held.texts.get(id).map(|(frame, _)| frame.clone()),
        }
    }

    fn all(&self) -> Vec<TaskFrame> {
        let held = lock(&self.held);
        held.list.iter().map(|_| TaskFrame::List).chain(held.texts.keys().cloned().map(TaskFrame::Task)).collect()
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

    /// Switches the tasks for every guest at once. Answers whether that changed anything. The caller fills them in with `tasks_changed`.
    pub(super) fn switch_tasks(&self, on: bool) -> bool {
        if !self.tasks.switch(on) {
            return false;
        }
        for out in self.guests.iter().filter(|g| g.state == ShareGuestState::Allowed).filter_map(|g| g.out.as_ref()) {
            out.push(self.about());
        }
        true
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
    /// Sends the guests what changed since the last call, and wakes the worker for words that must be read. The timer calls it, so a burst of
    /// writes is one round of frames.
    pub(super) fn tell_moved_tasks(&self) {
        let mut stale = false;
        for hosted in self.active() {
            hosted.tell_moved_tasks();
            stale |= !lock(&hosted.tasks.held).stale.is_empty();
        }
        if stale && let Some(wake) = &self.tasks_tx {
            // A full channel has a wake waiting already.
            let _ = wake.try_send(());
        }
    }
}

/// Tasks of this machine changed as `changes` says: every share that shows tasks applies the rule again, before the state lock is let go.
pub(crate) fn tasks_changed(state: &mut State, changes: &[Change]) {
    let State { tasks, shares, .. } = state;
    let commented: Vec<&str> = changes.iter().filter_map(|change| if let Change::Commented(comment) = change { Some(comment.item_id.as_str()) } else { None }).collect();
    for hosted in shares.active().filter(|hosted| hosted.tasks.on()) {
        let tree = tasks.session_tree(&hosted.session).unwrap_or_else(|e| {
            // Without an answer nobody knows what still belongs to the session, so guests see no task until the next write.
            tracing::warn!(error = %e, share = %hosted.id, "cannot read the tasks of a share");
            Vec::new()
        });
        hosted.tasks.refresh(tree, &commented);
    }
}

impl SharedTasks {
    /// Reads the words of the tasks that moved, one at a time: `words_of` takes the state lock for one task and lets it go.
    pub(super) fn read_words(&self, mut words_of: impl FnMut(&str) -> Result<ItemWords, TaskError>) {
        while let Some((item, id)) = self.take_stale() {
            // An error means the task went away meanwhile: the write that took it told `tasks_changed`.
            if let Ok(words) = words_of(&item) {
                self.put(id.clone(), task_frame(&id, &words));
            }
        }
    }
}

/// Reads the words of every task that moved and sends them.
fn read_moved(inner: &Inner) {
    let shared: Vec<Arc<SharedTasks>> = inner.state().shares.active().map(|hosted| hosted.tasks.clone()).collect();
    for shared in shared {
        shared.read_words(|item| inner.state().tasks.words(item, MAX_TASK_COMMENTS));
    }
    inner.state().shares.tell_moved_tasks();
}

/// Starts the thread that reads the words of tasks. It holds only a weak reference to the daemon, and ends when the daemon drops its sender
/// (`shutdown`).
pub(super) fn start_worker(inner: &Arc<Inner>, wakes: mpsc::Receiver<()>) {
    let reach = Arc::downgrade(inner);
    let spawned = std::thread::Builder::new().name("share-tasks".into()).spawn(move || {
        for () in wakes {
            let Some(inner) = reach.upgrade() else { return };
            if inner.stopping.load(Ordering::SeqCst) {
                return;
            }
            read_moved(&inner);
        }
    });
    if let Err(e) = spawned {
        tracing::warn!("cannot start the share tasks thread: {e}");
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
        shared.refresh(store.session_tree("s-1").unwrap(), &[]);
        read_words(shared, store);
    }

    fn read_words(shared: &SharedTasks, store: &TaskStore) {
        shared.read_words(|item| store.words(item, MAX_TASK_COMMENTS));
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
        shared.refresh(store.session_tree("s-1").unwrap(), &[&task, "t-elsewhere"]);
        read_words(&shared, &store);
        assert_eq!(shared.take_untold(), [TaskFrame::Task(id)]);
        store.update(&task, ItemUpdate { status: Some(Status::Done), ..Default::default() }).unwrap();
        look(&shared, &store);
        assert_eq!(shared.take_untold(), [TaskFrame::List]);
        store.update(&task, ItemUpdate { add_tags: vec!["x".into()], ..Default::default() }).unwrap();
        look(&shared, &store);
        assert!(shared.take_untold().is_empty(), "a tag is nothing a guest hears of");
    }

    #[test]
    fn words_that_were_read_before_their_task_left_the_set_do_not_come_in_after_it() {
        let mut store = TaskStore::open_in_memory().unwrap();
        let mine = add(&mut store, "Mine", "words", None, "s-1");
        let shared = SharedTasks::default();
        shared.switch(true);
        shared.refresh(store.session_tree("s-1").unwrap(), &[]);
        let (item, id) = shared.take_stale().unwrap();
        let read = task_frame(&id, &store.words(&item, MAX_TASK_COMMENTS).unwrap());
        store.update(&mine, ItemUpdate { session_id: Some(String::new()), ..Default::default() }).unwrap();
        shared.refresh(store.session_tree("s-1").unwrap(), &[]);
        shared.put(id.clone(), read);
        assert_eq!((shared.read(&TaskFrame::Task(id)), shared.take_untold()), (None, vec![TaskFrame::List]));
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
