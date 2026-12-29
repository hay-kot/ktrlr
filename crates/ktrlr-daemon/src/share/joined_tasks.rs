//! The tasks a host shares, as this guest holds them. The host sends them without being asked. It is a stranger's machine: what it sends is cut
//! to the limits an honest host keeps, and a text for a task that is not in its list is dropped.

use std::collections::{HashMap, HashSet};

use ::share::wire::{MAX_TASK_COMMENT_BYTES, MAX_TASK_COMMENTS, MAX_TASK_TEXT_BYTES, MAX_TASKS, SharePart, TaskComment, TaskRef, TaskState, clean_task_text};
use ktrlr_ops::agent::share_tasks::{JoinedTask, JoinedTaskComment, JoinedTaskRef, JoinedTaskState, JoinedTasks, JoinedTasksIn};
use ktrlr_proto::RpcError;

use super::guest::{Applied, Event, Joined, not_found};
use super::ops::own_id;
use crate::State;

/// The most text of tasks one joined share holds, in bytes: twice what an honest host sends. A task past it is kept without its text.
const MAX_HELD_BYTES: usize = 4 << 20;

/// The list as the event for the daemon thread, with each task once and after its parent. A parent that did not come before its task is dropped,
/// so no list can make a loop.
pub(super) fn list_event(tasks: Vec<TaskRef>, left_out: usize) -> Event {
    let mut seen = HashSet::new();
    // Not `collect`: it reuses the room of the host's list, which can be a whole frame long.
    let mut kept: Vec<TaskRef> = Vec::new();
    for mut task in tasks.into_iter().take(MAX_TASKS).filter_map(TaskRef::cleaned) {
        task.parent = task.parent.filter(|parent| seen.contains(parent));
        if seen.insert(task.id.clone()) {
            kept.push(task);
        }
    }
    Event::Tasks { tasks: kept, left_out }
}

/// One task's text and comments. `now` is this machine's clock: a time after it is no time a comment was written at.
pub(super) fn task_event(id: String, text: &str, comments: Vec<TaskComment>, earlier: usize, cut: bool, now: u64) -> Event {
    let (text, mut cut_here) = clean_task_text(text, MAX_TASK_TEXT_BYTES);
    let too_many = comments.len().saturating_sub(MAX_TASK_COMMENTS);
    let mut kept = Vec::new();
    for comment in comments.into_iter().skip(too_many) {
        let (text, short) = clean_task_text(&comment.text, MAX_TASK_COMMENT_BYTES);
        cut_here |= short;
        kept.push(JoinedTaskComment { text, at: comment.at.min(now) });
    }
    Event::Task(Box::new(JoinedTask { id, text, comments: kept, earlier: earlier.saturating_add(too_many), cut: cut || cut_here }))
}

pub(super) fn list_weight(tasks: &[TaskRef]) -> usize {
    tasks.iter().map(|task| size_of::<TaskRef>() + task.id.len() + task.title.len() + task.epic.as_ref().map_or(0, String::len)).sum()
}

pub(super) fn weight(task: &JoinedTask) -> usize {
    size_of::<JoinedTask>() + task.id.len() + task.text.len() + task.comments.iter().map(|comment| size_of::<JoinedTaskComment>() + comment.text.len()).sum::<usize>()
}

#[derive(Default)]
pub(super) struct Held {
    listed: bool,
    list: Vec<JoinedTaskRef>,
    left_out: usize,
    pub(super) revision: u64,
    /// By id, only of tasks in `list`.
    texts: HashMap<String, JoinedTask>,
}

fn ref_of(task: TaskRef) -> JoinedTaskRef {
    let state = match task.state {
        TaskState::Open => JoinedTaskState::Open,
        TaskState::InProgress => JoinedTaskState::InProgress,
        TaskState::Done => JoinedTaskState::Done,
        TaskState::Cancelled => JoinedTaskState::Cancelled,
        TaskState::Other => JoinedTaskState::Other,
    };
    JoinedTaskRef { id: task.id, parent: task.parent, title: task.title, state, epic: task.epic }
}

impl Joined {
    /// The parts of the share as the host names them now. Without the tasks, this guest drops the list and every text.
    pub(super) fn tasks_named(&mut self, parts: &[SharePart]) {
        if !parts.contains(&SharePart::Tasks) && self.tasks.listed {
            self.tasks = Held { revision: self.tasks.revision + 1, ..Held::default() };
        }
    }

    pub(super) fn tasks_listed(&mut self, tasks: Vec<TaskRef>, left_out: usize) -> Applied {
        let list: Vec<JoinedTaskRef> = tasks.into_iter().map(ref_of).collect();
        let held = &mut self.tasks;
        if !self.parts.contains(&SharePart::Tasks) || (held.listed && held.list == list && held.left_out == left_out) {
            return Applied::Ignored;
        }
        let ids: HashSet<&str> = list.iter().map(|task| task.id.as_str()).collect();
        held.texts.retain(|id, _| ids.contains(id.as_str()));
        (held.listed, held.list, held.left_out) = (true, list, left_out);
        held.revision += 1;
        Applied::Changed
    }

    pub(super) fn task_came(&mut self, mut task: JoinedTask) -> Applied {
        let held = &mut self.tasks;
        if held.texts.get(&task.id) == Some(&task) || !held.list.iter().any(|listed| listed.id == task.id) {
            return Applied::Ignored;
        }
        let others: usize = held.texts.values().filter(|other| other.id != task.id).map(weight).sum();
        if others + weight(&task) > MAX_HELD_BYTES {
            task = JoinedTask { id: task.id, text: String::new(), comments: Vec::new(), earlier: 0, cut: true };
        }
        held.texts.insert(task.id.clone(), task);
        held.revision += 1;
        Applied::Changed
    }
}

/// `share.joined_tasks`.
pub(super) fn read(state: &State, input: &JoinedTasksIn) -> Result<JoinedTasks, RpcError> {
    let id = own_id(&input.joined);
    let held = &state.shares.joined.get(id).ok_or_else(|| not_found(id))?.tasks;
    Ok(JoinedTasks {
        joined: id.to_owned(),
        machine: sessions::LOCAL_MACHINE.to_owned(),
        tasks: held.list.clone(),
        left_out: held.left_out,
        listed: held.listed,
        revision: held.revision,
        task: input.task.as_deref().and_then(|task| held.texts.get(task)).cloned(),
    })
}

#[cfg(test)]
mod tests {
    use super::super::guest::Finale;
    use super::*;

    const NOW: u64 = 1_000;

    fn entry(id: &str, parent: Option<&str>) -> TaskRef {
        TaskRef { id: id.into(), parent: parent.map(Into::into), title: format!("Title {id}"), state: TaskState::Open, epic: None }
    }

    fn text(id: &str, words: &str) -> Event {
        task_event(id.into(), words, vec![TaskComment { text: "hi".into(), at: 7 }], 0, false, NOW)
    }

    fn named(joined: &mut Joined, parts: &[SharePart]) {
        joined.apply(Event::About { session: None, parts: parts.to_vec() }, 3);
    }

    fn welcomed() -> Joined {
        let (commands, _) = tokio::sync::mpsc::unbounded_channel();
        let mut joined = Joined::new("sj-1".into(), "Alex".into(), 1, None, commands, Finale::default());
        joined.apply(Event::Welcomed { host: "hayden".into(), agent: "claude".into(), ends_at: Some(9), you: 1, role: None, can: Vec::new() }, 3);
        joined
    }

    fn sharing(tasks: Vec<TaskRef>) -> Joined {
        let mut joined = welcomed();
        named(&mut joined, &[SharePart::Agent, SharePart::Tasks]);
        assert_eq!(joined.apply(list_event(tasks, 0), 4), Applied::Changed);
        joined
    }

    fn words(joined: &Joined, id: &str) -> Option<String> {
        joined.tasks.texts.get(id).map(|task| task.text.clone())
    }

    #[test]
    fn a_list_replaces_the_one_before_and_a_task_that_left_takes_its_text_along() {
        let mut joined = sharing(vec![entry("k-1", None), entry("k-2", Some("k-1"))]);
        assert_eq!(joined.apply(text("k-1", "one"), 5), Applied::Changed);
        assert_eq!(joined.apply(text("k-2", "two"), 5), Applied::Changed);
        let before = joined.view(5).tasks_revision;
        assert_eq!(joined.apply(text("k-2", "two"), 5), Applied::Ignored, "the same text is no news");
        assert_eq!(joined.apply(list_event(vec![entry("k-1", None)], 0), 6), Applied::Changed);
        assert_eq!((words(&joined, "k-1").as_deref(), words(&joined, "k-2")), (Some("one"), None));
        assert!(joined.view(6).tasks_revision > before);
        assert_eq!(joined.apply(text("k-2", "late"), 7), Applied::Ignored, "a text that comes after its task left is dropped");
    }

    #[test]
    fn tasks_the_host_did_not_name_are_not_held_and_go_when_they_are_switched_off() {
        let mut joined = welcomed();
        assert_eq!(joined.apply(list_event(vec![entry("k-1", None)], 0), 4), Applied::Ignored);
        assert_eq!(joined.view(4).tasks_revision, 0);

        let mut joined = sharing(vec![entry("k-1", None)]);
        joined.apply(text("k-1", "one"), 5);
        let before = joined.view(5).tasks_revision;
        named(&mut joined, &[SharePart::Agent]);
        assert!(joined.tasks.list.is_empty() && joined.tasks.texts.is_empty() && !joined.tasks.listed);
        assert!(joined.view(6).tasks_revision > before);
    }

    #[test]
    fn a_hostile_list_makes_no_loop_and_no_task_twice() {
        let odd = vec![entry("k-1", Some("k-2")), entry("k-2", Some("k-1")), entry("k-3", Some("k-3")), entry("k-1", Some("k-2")), entry("../k", None)];
        let Event::Tasks { tasks, .. } = list_event(odd, 0) else { panic!("a list") };
        assert_eq!(tasks, [entry("k-1", None), entry("k-2", Some("k-1")), entry("k-3", None)]);
        let Event::Tasks { tasks, .. } = list_event((0..MAX_TASKS + 9).map(|n| entry(&format!("k-{n}"), None)).collect(), 0) else { panic!("a list") };
        assert_eq!(tasks.len(), MAX_TASKS);
    }

    #[test]
    fn a_hostile_text_is_cleaned_and_cut_and_the_whole_stays_in_little_room() {
        let comments = (0..MAX_TASK_COMMENTS as u64 + 5).map(|n| TaskComment { text: format!("{n}"), at: u64::MAX }).collect();
        let Event::Task(task) = task_event("k-0".into(), &format!("a\u{202e}b{}", "x".repeat(MAX_TASK_TEXT_BYTES)), comments, usize::MAX, false, NOW) else { panic!("a task") };
        assert!(task.text.starts_with("abx") && task.text.len() == MAX_TASK_TEXT_BYTES && task.cut);
        assert_eq!((task.comments.len(), task.comments[0].text.as_str(), task.comments[0].at, task.earlier), (MAX_TASK_COMMENTS, "5", NOW, usize::MAX));

        let mut joined = sharing((0..MAX_TASKS).map(|n| entry(&format!("k-{n}"), None)).collect());
        for n in 0..MAX_TASKS {
            joined.apply(text(&format!("k-{n}"), &"x".repeat(MAX_TASK_TEXT_BYTES)), 5);
        }
        assert!(joined.tasks.texts.values().map(weight).sum::<usize>() < MAX_HELD_BYTES + MAX_TASKS * 200);
        assert_eq!(joined.tasks.texts.len(), MAX_TASKS, "a task past the limit is held without its text");
        assert_eq!(words(&joined, "k-499").as_deref(), Some(""));
    }
}
