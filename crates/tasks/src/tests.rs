use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use ktrlr_kernel::Timestamp;

use crate::*;

fn store() -> TaskStore {
    let counter = Arc::new(AtomicI64::new(0));
    let mut next_id = 0u32;
    TaskStore::open_in_memory().unwrap().with_clock(move || Timestamp(1_000 + counter.fetch_add(1, Ordering::SeqCst))).with_ids(move |prefix| {
        next_id += 1;
        format!("{prefix}{next_id:03}")
    })
}

fn frozen_store() -> TaskStore {
    let mut next_id = 0u32;
    TaskStore::open_in_memory().unwrap().with_clock(|| Timestamp(5_000)).with_ids(move |prefix| {
        next_id += 1;
        format!("{prefix}{next_id:03}")
    })
}

fn new(kind: ItemType, title: &str, parent: Option<&str>) -> NewItem {
    NewItem { kind, title: title.into(), desc: String::new(), parent_id: parent.map(String::from), repo: String::new(), tags: vec![], session_id: String::new(), props: Default::default() }
}

fn epic(s: &mut TaskStore, title: &str) -> Item {
    s.create(new(ItemType::Epic, title, None)).unwrap().0
}

fn task(s: &mut TaskStore, title: &str, parent: &Item) -> Item {
    s.create(new(ItemType::Task, title, Some(&parent.id))).unwrap().0
}

fn status(s: Status) -> ItemUpdate {
    ItemUpdate { status: Some(s), ..Default::default() }
}

fn updated_ids(changes: &[Change]) -> Vec<String> {
    changes.iter().filter_map(|c| if let Change::Updated(i) = c { Some(i.id.clone()) } else { None }).collect()
}

fn ids(items: &[Item]) -> Vec<&str> {
    items.iter().map(|i| i.id.as_str()).collect()
}

#[test]
fn ids_use_prefixes_and_random_alphabet() {
    let mut s = TaskStore::open_in_memory().unwrap();
    let e = epic(&mut s, "e");
    let t = task(&mut s, "t", &e);
    let (c, _) = s.comment(&t.id, "hi", Default::default()).unwrap();
    for (id, prefix) in [(&e.id, "t-"), (&t.id, "t-"), (&c.id, "tc-")] {
        let rest = id.strip_prefix(prefix).unwrap();
        assert_eq!(rest.len(), 8);
        assert!(rest.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()));
    }
}

#[test]
fn primary_key_collision_retries_once() {
    let mut calls = vec!["t-dup", "t-dup", "t-fresh"].into_iter();
    let mut s = TaskStore::open_in_memory().unwrap().with_ids(move |_| calls.next().unwrap().to_string());
    epic(&mut s, "first");
    let again = s.create(new(ItemType::Epic, "second", None)).unwrap().0;
    assert_eq!(again.id, "t-fresh");
}

#[test]
fn create_infers_epic_and_depth() {
    let mut s = store();
    let e = epic(&mut s, "e");
    assert_eq!((e.epic_id.as_str(), e.depth, e.status), ("", 0, Status::Open));
    let a = task(&mut s, "a", &e);
    assert_eq!((a.epic_id.as_str(), a.parent_id.as_str(), a.depth), (e.id.as_str(), e.id.as_str(), 1));
    let b = task(&mut s, "b", &a);
    assert_eq!((b.epic_id.as_str(), b.parent_id.as_str(), b.depth), (e.id.as_str(), a.id.as_str(), 2));
}

#[test]
fn create_validates() {
    let mut s = store();
    let e = epic(&mut s, "e");
    assert!(matches!(s.create(new(ItemType::Task, "", Some(&e.id))), Err(TaskError::Invalid(_))));
    assert!(matches!(s.create(new(ItemType::Task, "x", None)), Err(TaskError::Invalid(_))));
    assert!(matches!(s.create(new(ItemType::Epic, "x", Some(&e.id))), Err(TaskError::Invalid(_))));
    assert!(matches!(s.create(new(ItemType::Task, "x", Some("t-nope"))), Err(TaskError::NotFound(_))));
    let mut bad = new(ItemType::Task, "x", Some(&e.id));
    bad.tags = vec!["a,b".into()];
    assert!(matches!(s.create(bad), Err(TaskError::Invalid(_))));
}

#[test]
fn create_refuses_depth_over_ten() {
    let mut s = store();
    let mut parent = epic(&mut s, "e");
    for _ in 0..10 {
        parent = task(&mut s, "t", &parent);
    }
    assert_eq!(parent.depth, 10);
    assert!(matches!(s.create(new(ItemType::Task, "deep", Some(&parent.id))), Err(TaskError::Invalid(_))));
}

#[test]
fn create_emits_parent_blocked_change() {
    let mut s = store();
    let e = epic(&mut s, "e");
    let (child, changes) = s.create(new(ItemType::Task, "a", Some(&e.id))).unwrap();
    assert_eq!(changes.len(), 2);
    assert_eq!(changes[0], Change::Created(child.clone()));
    let Change::Updated(parent) = &changes[1] else { panic!("expected parent update") };
    assert_eq!(parent.id, e.id);
    assert!(parent.blocked);

    let (_, changes) = s.create(new(ItemType::Task, "b", Some(&e.id))).unwrap();
    assert!(updated_ids(&changes).is_empty(), "parent was already blocked");
}

#[test]
fn blocked_follows_children_and_blockers() {
    let mut s = store();
    let e = epic(&mut s, "e");
    let a = task(&mut s, "a", &e);
    let b = task(&mut s, "b", &e);
    assert!(s.get(&e.id).unwrap().blocked);

    s.update(&b.id, ItemUpdate { add_blocker: Some(a.id.clone()), ..Default::default() }).unwrap();
    let b_now = s.get(&b.id).unwrap();
    assert!(b_now.blocked);
    assert_eq!(b_now.blocker_ids, vec![a.id.clone()]);

    s.update(&a.id, status(Status::Done)).unwrap();
    let b_now = s.get(&b.id).unwrap();
    assert!(!b_now.blocked);
    assert!(b_now.blocker_ids.is_empty());

    s.update(&b.id, status(Status::Cancelled)).unwrap();
    assert!(!s.get(&e.id).unwrap().blocked);
}

#[test]
fn list_and_all_fill_blocker_ids() {
    let mut s = store();
    let e = epic(&mut s, "e");
    let a = task(&mut s, "a", &e);
    let b = task(&mut s, "b", &e);
    s.update(&b.id, ItemUpdate { add_blocker: Some(a.id.clone()), ..Default::default() }).unwrap();
    let listed = s.list(&ListFilter { epic_id: Some(e.id.clone()), ..Default::default() }).unwrap();
    assert_eq!(listed.iter().find(|i| i.id == b.id).unwrap().blocker_ids, vec![a.id.clone()]);
    assert_eq!(s.all().unwrap().iter().find(|i| i.id == b.id).unwrap().blocker_ids, vec![a.id]);
}

#[test]
fn status_change_emits_parent_and_blocked_items() {
    let mut s = store();
    let e = epic(&mut s, "e");
    let a = task(&mut s, "a", &e);
    let b = task(&mut s, "b", &e);
    s.update(&b.id, ItemUpdate { add_blocker: Some(a.id.clone()), ..Default::default() }).unwrap();

    let (_, changes) = s.update(&a.id, status(Status::Done)).unwrap();
    assert_eq!(updated_ids(&changes)[0], a.id);
    assert!(updated_ids(&changes).contains(&b.id), "b is no longer blocked");
    assert!(!updated_ids(&changes).contains(&e.id), "b still keeps the epic blocked");

    let (_, changes) = s.update(&b.id, status(Status::Done)).unwrap();
    assert_eq!(updated_ids(&changes), vec![b.id.clone(), e.id.clone()]);
}

#[test]
fn blocker_add_and_remove_emit_blocked_item() {
    let mut s = store();
    let e = epic(&mut s, "e");
    let a = task(&mut s, "a", &e);
    let b = task(&mut s, "b", &e);

    let (_, changes) = s.update(&b.id, ItemUpdate { add_blocker: Some(a.id.clone()), ..Default::default() }).unwrap();
    assert_eq!(updated_ids(&changes), vec![b.id.clone()], "only the blocked item changes, its blocker does not");
    let Change::Updated(item) = &changes[0] else { unreachable!() };
    assert_eq!(item.blocker_ids, vec![a.id.clone()]);

    let (_, changes) = s.update(&b.id, ItemUpdate { remove_blocker: Some(a.id.clone()), ..Default::default() }).unwrap();
    let Change::Updated(item) = &changes[0] else { unreachable!() };
    assert!(item.blocker_ids.is_empty());
    assert!(!item.blocked);
}

#[test]
fn blocker_cycles_are_refused() {
    let mut s = store();
    let e = epic(&mut s, "e");
    let a = task(&mut s, "a", &e);
    let b = task(&mut s, "b", &e);
    let c = task(&mut s, "c", &e);
    let add = |blocker: &Item| ItemUpdate { add_blocker: Some(blocker.id.clone()), ..Default::default() };

    assert!(matches!(s.update(&a.id, add(&a)), Err(TaskError::Cycle { .. })));
    s.update(&b.id, add(&a)).unwrap();
    s.update(&c.id, add(&b)).unwrap();
    assert!(matches!(s.update(&a.id, add(&c)), Err(TaskError::Cycle { .. })));
    assert!(matches!(s.update(&a.id, add(&b)), Err(TaskError::Cycle { .. })));
    let a_before = s.get(&a.id).unwrap();
    let refused = ItemUpdate { status: Some(Status::Done), title: Some("renamed".into()), ..add(&c) };
    assert!(matches!(s.update(&a.id, refused), Err(TaskError::Cycle { .. })));
    assert_eq!(s.get(&a.id).unwrap(), a_before, "a refused blocker applies none of the call's changes");
    assert!(matches!(s.update(&a.id, ItemUpdate { add_blocker: Some("t-nope".into()), ..Default::default() }), Err(TaskError::NotFound(_))));
    s.update(&c.id, ItemUpdate { remove_blocker: Some("t-nope".into()), ..Default::default() }).unwrap();
}

#[test]
fn would_cycle_cases() {
    let e = |pairs: &[(&str, &str)]| pairs.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect::<Vec<_>>();
    assert!(would_cycle(&[], "A", "A"));
    assert!(would_cycle(&e(&[("A", "B")]), "B", "A"));
    assert!(!would_cycle(&e(&[("A", "B")]), "B", "C"));
    assert!(would_cycle(&e(&[("A", "B"), ("B", "C")]), "C", "A"));
    assert!(!would_cycle(&e(&[("A", "C"), ("B", "C"), ("A", "B")]), "D", "A"));
}

#[test]
fn failed_blocker_add_leaves_status_unchanged() {
    let mut s = store();
    let e = epic(&mut s, "e");
    let a = task(&mut s, "a", &e);
    let result = s.update(&a.id, ItemUpdate { status: Some(Status::Done), title: Some("renamed".into()), add_blocker: Some(a.id.clone()), ..Default::default() });
    assert!(matches!(result, Err(TaskError::Cycle { .. })));
    let after = s.get(&a.id).unwrap();
    assert_eq!((after.status, after.title.as_str()), (Status::Open, "a"));
}

#[test]
fn failed_epic_cascade_blocker_add_rolls_back_children() {
    let mut s = store();
    let e = epic(&mut s, "e");
    let a = task(&mut s, "a", &e);
    let result = s.update(&e.id, ItemUpdate { status: Some(Status::Done), add_blocker: Some("t-nope".into()), ..Default::default() });
    assert!(matches!(result, Err(TaskError::NotFound(_))));
    assert_eq!(s.get(&a.id).unwrap().status, Status::Open);
    assert_eq!(s.get(&e.id).unwrap().status, Status::Open);
}

#[test]
fn epic_cascade_to_done_and_cancelled() {
    for target in [Status::Done, Status::Cancelled] {
        let mut s = store();
        let e = epic(&mut s, "e");
        let a = task(&mut s, "a", &e);
        let b = task(&mut s, "b", &a);
        let c = task(&mut s, "c", &e);
        s.update(&c.id, status(Status::Cancelled)).unwrap();
        let c_before = s.get(&c.id).unwrap();

        let (_, changes) = s.update(&e.id, status(target)).unwrap();
        assert_eq!(s.get(&a.id).unwrap().status, target);
        assert_eq!(s.get(&b.id).unwrap().status, target);
        assert_eq!(s.get(&c.id).unwrap(), c_before, "terminal items are kept as they are");
        let touched = updated_ids(&changes);
        assert_eq!(touched[0], e.id);
        assert!(touched.contains(&a.id) && touched.contains(&b.id) && !touched.contains(&c.id));
    }
}

#[test]
fn no_cascade_without_status_change_or_for_tasks() {
    let mut s = store();
    let e = epic(&mut s, "e");
    let a = task(&mut s, "a", &e);
    let b = task(&mut s, "b", &a);

    s.update(&e.id, ItemUpdate { title: Some("renamed".into()), ..Default::default() }).unwrap();
    assert_eq!(s.get(&a.id).unwrap().status, Status::Open);

    s.update(&e.id, status(Status::Open)).unwrap();
    assert_eq!(s.get(&a.id).unwrap().status, Status::Open);

    s.update(&e.id, status(Status::InProgress)).unwrap();
    assert_eq!(s.get(&a.id).unwrap().status, Status::Open);

    s.update(&a.id, status(Status::Done)).unwrap();
    assert_eq!(s.get(&b.id).unwrap().status, Status::Open, "a task's status never cascades");

    s.update(&e.id, status(Status::Done)).unwrap();
    s.update(&e.id, status(Status::Done)).unwrap();
}

#[test]
fn any_status_moves_to_any_other() {
    let mut s = store();
    let e = epic(&mut s, "e");
    let a = task(&mut s, "a", &e);
    for st in [Status::Done, Status::Open, Status::Cancelled, Status::InProgress] {
        assert_eq!(s.update(&a.id, status(st)).unwrap().0.status, st);
    }
}

#[test]
fn update_missing_item_is_not_found() {
    let mut s = store();
    assert!(matches!(s.update("t-nope", status(Status::Done)), Err(TaskError::NotFound(_))));
}

#[test]
fn update_sets_fields_and_bumps_updated_at() {
    let mut s = store();
    let e = epic(&mut s, "e");
    let a = task(&mut s, "a", &e);
    let (u, _) = s.update(&a.id, ItemUpdate { title: Some("b".into()), desc: Some("d".into()), session_id: Some("s1".into()), ..Default::default() }).unwrap();
    assert_eq!((u.title.as_str(), u.desc.as_str(), u.session_id.as_str()), ("b", "d", "s1"));
    assert!(u.updated_at > a.updated_at);
    assert_eq!(u.created_at, a.created_at);
}

#[test]
fn tags_round_trip_and_edits() {
    let mut s = store();
    let e = epic(&mut s, "e");
    let mut n = new(ItemType::Task, "a", Some(&e.id));
    n.tags = vec!["  Bug ".into(), "bug".into(), "ui".into(), "".into()];
    let a = s.create(n).unwrap().0;
    assert_eq!(a.tags, vec!["Bug", "ui"]);
    assert_eq!(s.get(&a.id).unwrap().tags, vec!["Bug", "ui"]);

    let edit = |s: &mut TaskStore, u: ItemUpdate| s.update(&a.id, u).unwrap().0.tags;
    assert_eq!(edit(&mut s, ItemUpdate { add_tags: vec!["BUG".into(), "new".into()], ..Default::default() }), vec!["Bug", "ui", "new"]);
    assert_eq!(edit(&mut s, ItemUpdate { remove_tags: vec!["UI".into()], ..Default::default() }), vec!["Bug", "new"]);
    assert_eq!(edit(&mut s, ItemUpdate { clear_tags: true, add_tags: vec!["x".into()], ..Default::default() }), vec!["x"]);
    assert_eq!(edit(&mut s, ItemUpdate { clear_tags: true, ..Default::default() }), Vec::<String>::new());
    assert!(matches!(s.update(&a.id, ItemUpdate { add_tags: vec!["a,b".into()], ..Default::default() }), Err(TaskError::Invalid(_))));
}

#[test]
fn removing_an_invalid_stored_tag_skips_validation() {
    let mut s = store();
    let e = epic(&mut s, "e");
    let a = task(&mut s, "a", &e);
    s.conn_for_test().execute("UPDATE task_items SET tags = '[\"bad,tag\"]' WHERE id = ?", [&a.id]).unwrap();
    let (u, _) = s.update(&a.id, ItemUpdate { remove_tags: vec!["bad,tag".into()], ..Default::default() }).unwrap();
    assert!(u.tags.is_empty());
}

#[test]
fn list_order_with_equal_timestamps() {
    let mut s = frozen_store();
    let e = epic(&mut s, "e");
    let a = task(&mut s, "a", &e);
    let b = task(&mut s, "b", &e);
    let c = task(&mut s, "c", &a);

    let default = s.list(&ListFilter::default()).unwrap();
    assert_eq!(ids(&default), vec![c.id.as_str(), b.id.as_str(), a.id.as_str(), e.id.as_str()]);

    let in_epic = s.list(&ListFilter { epic_id: Some(e.id.clone()), ..Default::default() }).unwrap();
    assert_eq!(ids(&in_epic), vec![a.id.as_str(), b.id.as_str(), c.id.as_str()]);

    let mut n = new(ItemType::Task, "r", Some(&e.id));
    n.repo = "o/r".into();
    let r1 = s.create(n.clone()).unwrap().0;
    let r2 = s.create(n).unwrap().0;
    let by_repo = s.list(&ListFilter { repo: Some("o/r".into()), ..Default::default() }).unwrap();
    assert_eq!(ids(&by_repo), vec![r1.id.as_str(), r2.id.as_str()]);
}

#[test]
fn list_filters() {
    let mut s = store();
    let e = epic(&mut s, "e");
    let mut n = new(ItemType::Task, "a", Some(&e.id));
    n.tags = vec!["Bug".into(), "ui".into()];
    n.repo = "o/r".into();
    n.session_id = "s1".into();
    let a = s.create(n).unwrap().0;
    let b = task(&mut s, "b", &e);
    s.update(&b.id, status(Status::Done)).unwrap();

    let f = |f: ListFilter| ids(&s.list(&f).unwrap()).into_iter().map(String::from).collect::<Vec<_>>();
    assert_eq!(f(ListFilter { status: Some(Status::Done), ..Default::default() }), vec![b.id.clone()]);
    assert_eq!(f(ListFilter { session_id: Some("s1".into()), ..Default::default() }), vec![a.id.clone()]);
    assert_eq!(f(ListFilter { tags: vec!["bug".into(), "UI".into()], ..Default::default() }), vec![a.id.clone()]);
    assert!(f(ListFilter { tags: vec!["bug".into(), "other".into()], ..Default::default() }).is_empty());
    assert!(f(ListFilter { repo: Some("x/y".into()), ..Default::default() }).is_empty());
}

#[test]
fn comments_round_trip_without_touching_the_item() {
    let mut s = store();
    let e = epic(&mut s, "e");
    let a = task(&mut s, "a", &e);
    let (c1, changes) = s.comment(&a.id, "first", Default::default()).unwrap();
    assert_eq!(changes, vec![Change::Commented(c1.clone())]);
    let (c2, _) = s.comment(&a.id, "second", Default::default()).unwrap();
    assert_eq!(s.comments(&a.id).unwrap(), vec![c1, c2]);
    assert_eq!(s.get(&a.id).unwrap().updated_at, a.updated_at);
    assert!(matches!(s.comment(&a.id, "  ", Default::default()), Err(TaskError::Invalid(_))));
    assert!(matches!(s.comment("t-nope", "x", Default::default()), Err(TaskError::NotFound(_))));
    assert!(matches!(s.comments("t-nope"), Err(TaskError::NotFound(_))));
}

fn next_id(s: &TaskStore, f: NextFilter) -> Result<String, TaskError> {
    s.next(&f).map(|i| i.id)
}

#[test]
fn next_picks_deepest_oldest_leaf() {
    let mut s = store();
    let e = epic(&mut s, "e");
    let a = task(&mut s, "a", &e);
    let leaf = task(&mut s, "leaf", &a);
    let _b = task(&mut s, "b", &e);
    assert_eq!(next_id(&s, NextFilter::default()).unwrap(), leaf.id, "a is blocked by its open child");
    assert!(s.get(&leaf.id).unwrap().session_id.is_empty(), "next never assigns");
}

#[test]
fn next_is_empty_and_never_returns_an_epic() {
    let mut s = store();
    assert!(matches!(next_id(&s, NextFilter::default()), Err(TaskError::NotFound(_))));
    let e = epic(&mut s, "childless epic");
    assert!(matches!(next_id(&s, NextFilter::default()), Err(TaskError::NotFound(_))));
    s.update(&e.id, ItemUpdate { session_id: Some("s1".into()), status: Some(Status::InProgress), ..Default::default() }).unwrap();
    let f = NextFilter { session_id: Some("s1".into()), ..Default::default() };
    assert!(matches!(next_id(&s, f), Err(TaskError::NotFound(_))), "resume skips epics too");
}

#[test]
fn next_epic_filter() {
    let mut s = store();
    let e1 = epic(&mut s, "e1");
    let e2 = epic(&mut s, "e2");
    let _a = task(&mut s, "a", &e1);
    let b = task(&mut s, "b", &e2);
    assert_eq!(next_id(&s, NextFilter { epic_id: Some(e2.id.clone()), ..Default::default() }).unwrap(), b.id);
}

#[test]
fn next_resumes_the_callers_in_progress_leaf() {
    let mut s = store();
    let e = epic(&mut s, "e");
    let a = task(&mut s, "a", &e);
    let b = task(&mut s, "b", &e);
    s.update(&b.id, ItemUpdate { status: Some(Status::InProgress), session_id: Some("s1".into()), ..Default::default() }).unwrap();
    let mine = NextFilter { session_id: Some("s1".into()), ..Default::default() };
    assert_eq!(next_id(&s, mine).unwrap(), b.id);
    let other = NextFilter { session_id: Some("s2".into()), ..Default::default() };
    assert_eq!(next_id(&s, other).unwrap(), a.id, "another session claims the open task");
    let wrong_epic = NextFilter { session_id: Some("s1".into()), epic_id: Some("t-other".into()), ..Default::default() };
    assert!(matches!(next_id(&s, wrong_epic), Err(TaskError::NotFound(_))));
}

#[test]
fn next_skips_assigned_and_blocked_items() {
    let mut s = store();
    let e = epic(&mut s, "e");
    let a = task(&mut s, "a", &e);
    let b = task(&mut s, "b", &e);
    let c = task(&mut s, "c", &e);
    s.update(&a.id, ItemUpdate { session_id: Some("s9".into()), ..Default::default() }).unwrap();
    s.update(&b.id, ItemUpdate { add_blocker: Some(c.id.clone()), ..Default::default() }).unwrap();
    assert_eq!(next_id(&s, NextFilter::default()).unwrap(), c.id);
    s.update(&c.id, status(Status::Done)).unwrap();
    assert_eq!(next_id(&s, NextFilter::default()).unwrap(), b.id);
}

#[test]
fn next_finds_a_repo_match_past_the_first_row() {
    let mut s = store();
    let e = epic(&mut s, "e");
    let _first = task(&mut s, "first", &e);
    let mut n = new(ItemType::Task, "match", Some(&e.id));
    n.repo = "o/r".into();
    let want = s.create(n).unwrap().0;
    assert_eq!(next_id(&s, NextFilter { repo: Some("o/r".into()), ..Default::default() }).unwrap(), want.id);
    assert!(matches!(next_id(&s, NextFilter { repo: Some("x/y".into()), ..Default::default() }), Err(TaskError::NotFound(_))));

    s.update(&want.id, ItemUpdate { status: Some(Status::InProgress), session_id: Some("s1".into()), ..Default::default() }).unwrap();
    let resume = NextFilter { session_id: Some("s1".into()), repo: Some("o/r".into()), ..Default::default() };
    assert_eq!(next_id(&s, resume).unwrap(), want.id);
    let resume_other = NextFilter { session_id: Some("s1".into()), repo: Some("x/y".into()), ..Default::default() };
    assert!(matches!(next_id(&s, resume_other), Err(TaskError::NotFound(_))));
}

#[test]
fn timestamp_wire_format() {
    let ts = Timestamp(1_764_882_000_123_456_789);
    let json = serde_json::to_string(&ts).unwrap();
    assert_eq!(json, "\"2025-12-04T21:00:00.123456789Z\"");
    assert_eq!(serde_json::from_str::<Timestamp>(&json).unwrap(), ts);
    assert_eq!(serde_json::to_string(&Timestamp(0)).unwrap(), "\"1970-01-01T00:00:00.000000000Z\"");
    let schema = serde_json::to_value(schemars::schema_for!(Timestamp)).unwrap();
    assert_eq!(schema["type"], "string");
    assert_eq!(schema["format"], "date-time");
}

#[test]
fn item_wire_shape() {
    let mut s = store();
    let e = epic(&mut s, "e");
    let a = task(&mut s, "a", &e);
    let value = serde_json::to_value(&a).unwrap();
    assert_eq!(value["type"], "task");
    assert_eq!(value["status"], "open");
    assert_eq!(value["blocker_ids"], serde_json::json!([]));
    assert_eq!(serde_json::to_value(Status::InProgress).unwrap(), "in_progress");
    assert_eq!(serde_json::from_value::<Item>(value).unwrap(), a);
}

#[test]
fn status_filter_maps_to_status() {
    assert_eq!(StatusFilter::All.status(), None);
    assert_eq!(StatusFilter::InProgress.status(), Some(Status::InProgress));
}

#[test]
fn reopening_a_file_keeps_data_and_refuses_a_newer_version() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let path = dir.join("tasks.db");

    let id = {
        let mut s = TaskStore::open(&path).unwrap();
        epic(&mut s, "persisted").id
    };
    let s = TaskStore::open(&path).unwrap();
    assert_eq!(s.get(&id).unwrap().title, "persisted");
    drop(s);

    rusqlite::Connection::open(&path).unwrap().pragma_update(None, "user_version", 99).unwrap();
    match TaskStore::open(&path) {
        Err(TaskError::Open(ktrlr_kernel::db::OpenError::TooNew { found: 99, known: 4 })) => {}
        other => panic!("expected TooNew, got {:?}", other.map(|_| ())),
    }
}

#[test]
fn open_sets_pragmas() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let s = TaskStore::open(&dir.join("tasks.db")).unwrap();
    let mode: String = s.conn_for_test().pragma_query_value(None, "journal_mode", |r| r.get(0)).unwrap();
    let fk: bool = s.conn_for_test().pragma_query_value(None, "foreign_keys", |r| r.get(0)).unwrap();
    let busy: i64 = s.conn_for_test().pragma_query_value(None, "busy_timeout", |r| r.get(0)).unwrap();
    assert_eq!((mode.as_str(), fk, busy), ("wal", true, 5000));
    drop(s);
}

fn props(value: serde_json::Value) -> serde_json::Map<String, serde_json::Value> {
    value.as_object().expect("an object").clone()
}

#[test]
fn props_round_trip_on_create_get_and_list() {
    let mut s = store();
    let e = epic(&mut s, "e");
    let (t, _) = s.create(NewItem { props: props(serde_json::json!({ "acme.priority": 2, "acme.meta": { "a": [1] } })), ..new(ItemType::Task, "t", Some(&e.id)) }).unwrap();
    assert_eq!(t.props, props(serde_json::json!({ "acme.priority": 2, "acme.meta": { "a": [1] } })));
    assert_eq!(s.get(&t.id).unwrap().props, t.props);
    let listed = s.list(&ListFilter::default()).unwrap();
    assert_eq!(listed.iter().find(|i| i.id == t.id).unwrap().props, t.props);
    assert!(s.get(&e.id).unwrap().props.is_empty());
    assert_eq!(serde_json::to_value(&e).unwrap()["props"], serde_json::json!({}));
}

#[test]
fn props_update_merges_top_level_keys_and_null_removes() {
    let mut s = store();
    let e = epic(&mut s, "e");
    let (t, _) = s.create(NewItem { props: props(serde_json::json!({ "a": 1, "b": { "x": 1, "y": 2 }, "c": 3 })), ..new(ItemType::Task, "t", Some(&e.id)) }).unwrap();
    let patch = props(serde_json::json!({ "a": null, "b": { "x": 9 }, "d": 4, "never": null }));
    let (updated, _) = s.update(&t.id, ItemUpdate { props: Some(patch), ..Default::default() }).unwrap();
    assert_eq!(updated.props, props(serde_json::json!({ "b": { "x": 9 }, "c": 3, "d": 4 })));
    assert_eq!(s.get(&t.id).unwrap().props, updated.props);
}

#[test]
fn props_only_update_appears_in_changes() {
    let mut s = store();
    let e = epic(&mut s, "e");
    let t = task(&mut s, "t", &e);
    let (_, changes) = s.update(&t.id, ItemUpdate { props: Some(props(serde_json::json!({ "k": "v" }))), ..Default::default() }).unwrap();
    assert_eq!(updated_ids(&changes), vec![t.id.clone()]);
    assert!(matches!(&changes[0], Change::Updated(item) if item.props["k"] == "v"));
}

#[test]
fn props_on_comments_round_trip() {
    let mut s = store();
    let e = epic(&mut s, "e");
    let (c, changes) = s.comment(&e.id, "hi", props(serde_json::json!({ "acme.kind": "note" }))).unwrap();
    assert!(matches!(&changes[0], Change::Commented(x) if x.props == c.props));
    assert_eq!(s.comments(&e.id).unwrap()[0].props, props(serde_json::json!({ "acme.kind": "note" })));
    let (plain, _) = s.comment(&e.id, "no props", Default::default()).unwrap();
    assert!(plain.props.is_empty());
}

#[test]
fn delete_removes_a_leaf_with_its_comments_and_blocker_links() {
    let mut s = store();
    let e = epic(&mut s, "e");
    let leaf = task(&mut s, "leaf", &e);
    let other = task(&mut s, "other", &e);
    s.comment(&leaf.id, "note", Default::default()).unwrap();
    s.update(&other.id, ItemUpdate { add_blocker: Some(leaf.id.clone()), ..Default::default() }).unwrap();
    assert!(s.get(&other.id).unwrap().blocked);

    let changes = s.delete(&leaf.id).unwrap();

    assert_eq!(changes.first(), Some(&Change::Deleted(leaf.id.clone())));
    assert!(updated_ids(&changes).contains(&other.id));
    assert!(matches!(s.get(&leaf.id), Err(TaskError::NotFound(_))));
    assert!(!s.get(&other.id).unwrap().blocked);
    let count = |table: &str| -> i64 { s.conn_for_test().query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0)).unwrap() };
    assert_eq!((count("task_comments"), count("task_blockers")), (0, 0));
}

#[test]
fn delete_removes_links_where_the_item_is_blocked() {
    let mut s = store();
    let e = epic(&mut s, "e");
    let a = task(&mut s, "a", &e);
    let b = task(&mut s, "b", &e);
    s.update(&b.id, ItemUpdate { add_blocker: Some(a.id.clone()), ..Default::default() }).unwrap();
    s.delete(&b.id).unwrap();
    let links: i64 = s.conn_for_test().query_row("SELECT COUNT(*) FROM task_blockers", [], |r| r.get(0)).unwrap();
    assert_eq!(links, 0);
}

#[test]
fn delete_refuses_an_item_with_tasks_under_it() {
    let mut s = store();
    let e = epic(&mut s, "e");
    let parent = task(&mut s, "parent", &e);
    let child = task(&mut s, "child", &parent);
    assert!(matches!(s.delete(&parent.id), Err(TaskError::Invalid(_))));
    assert!(matches!(s.delete(&e.id), Err(TaskError::Invalid(_))));
    assert!(s.get(&child.id).is_ok());
    s.delete(&child.id).unwrap();
    s.delete(&parent.id).unwrap();
    s.delete(&e.id).unwrap();
    assert!(s.all().unwrap().is_empty());
}

#[test]
fn delete_of_an_unknown_id_is_not_found() {
    let mut s = store();
    assert!(matches!(s.delete("t-nope"), Err(TaskError::NotFound(_))));
}

fn node(title: &str, reference: &str, blockers: &[&str], children: Vec<NewTree>) -> NewTree {
    NewTree { item: new(ItemType::Task, title, None), reference: reference.into(), blockers: blockers.iter().map(|b| (*b).to_owned()).collect(), children }
}

#[test]
fn a_tree_creates_its_children_refs_and_blockers_in_one_write() {
    let mut s = store();
    let mut root = node("ship", "", &[], vec![node("design", "d", &[], vec![]), node("build", "b", &["d"], vec![node("tests", "t", &[], vec![])]), node("release", "r", &["b", "t"], vec![])]);
    root.item.kind = ItemType::Epic;
    let (epic, refs, changes) = s.create_tree(root).unwrap();

    assert_eq!(epic.kind, ItemType::Epic);
    assert_eq!(refs.keys().map(String::as_str).collect::<Vec<_>>(), ["b", "d", "r", "t"]);
    let created: Vec<&str> = changes.iter().filter_map(|c| if let Change::Created(i) = c { Some(i.title.as_str()) } else { None }).collect();
    assert_eq!(created, ["ship", "design", "build", "tests", "release"], "root first, then depth first");
    assert!(updated_ids(&changes).is_empty(), "nothing existed before");

    let tests = s.get(&refs["t"]).unwrap();
    assert_eq!((tests.parent_id.as_str(), tests.epic_id.as_str(), tests.depth), (refs["b"].as_str(), epic.id.as_str(), 2));
    assert_eq!(s.get(&refs["b"]).unwrap().blocker_ids, [refs["d"].clone()]);
    let mut release = s.get(&refs["r"]).unwrap().blocker_ids;
    release.sort();
    let mut want = vec![refs["b"].clone(), refs["t"].clone()];
    want.sort();
    assert_eq!(release, want);
    let next = s.next(&NextFilter { epic_id: Some(epic.id.clone()), ..Default::default() }).unwrap().id;
    assert!(next == refs["d"] || next == refs["t"], "only the unblocked leaves are actionable, got {next}");
}

/// t-tj9am5b9: a tree's items shared one creation time, so a list by creation time showed siblings in id order.
#[test]
fn a_trees_items_are_created_in_the_order_it_was_written() {
    let mut s = store();
    let mut root = node("ship", "", &[], (1..=6).map(|n| node(&format!("phase {n}"), "", &[], vec![])).collect());
    root.item.kind = ItemType::Epic;
    let (epic, _, _) = s.create_tree(root).unwrap();
    let listed = s.list(&ListFilter { epic_id: Some(epic.id.clone()), ..Default::default() }).unwrap();
    assert_eq!(listed.iter().map(|i| i.title.as_str()).collect::<Vec<_>>(), ["phase 1", "phase 2", "phase 3", "phase 4", "phase 5", "phase 6"]);
    assert!(listed.windows(2).all(|w| w[0].created_at < w[1].created_at));
}

#[test]
fn a_bad_tree_creates_nothing() {
    let mut s = store();
    let parent = epic(&mut s, "e");
    let count = |s: &TaskStore| s.all().unwrap().len();

    let unknown = node("a", "a", &["nope"], vec![]);
    let mut root = node("root", "", &[], vec![unknown]);
    root.item.parent_id = Some(parent.id.clone());
    assert!(matches!(s.create_tree(root), Err(TaskError::Invalid(_))));
    assert_eq!(count(&s), 1);

    let mut twice = node("root", "", &[], vec![node("a", "x", &[], vec![]), node("b", "x", &[], vec![])]);
    twice.item.parent_id = Some(parent.id.clone());
    assert!(matches!(s.create_tree(twice), Err(TaskError::Invalid(_))));

    let mut cycle = node("root", "", &[], vec![node("a", "a", &["b"], vec![]), node("b", "b", &["a"], vec![])]);
    cycle.item.parent_id = Some(parent.id.clone());
    assert!(matches!(s.create_tree(cycle), Err(TaskError::Cycle { .. })));

    let mut empty = node("root", "", &[], vec![node(" ", "", &[], vec![])]);
    empty.item.parent_id = Some(parent.id.clone());
    assert!(matches!(s.create_tree(empty), Err(TaskError::Invalid(_))));
    assert_eq!(count(&s), 1, "every failed tree rolled back");
}

#[test]
fn a_tree_under_an_existing_task_reports_the_parent_it_blocked() {
    let mut s = store();
    let e = epic(&mut s, "e");
    let mut root = node("sub", "", &[], vec![node("leaf", "", &[], vec![])]);
    root.item.parent_id = Some(e.id.clone());
    let (_, _, changes) = s.create_tree(root).unwrap();
    assert_eq!(updated_ids(&changes), [e.id.clone()]);
}

#[test]
fn archive_takes_a_finished_tree_out_of_the_default_list_and_restore_brings_it_back() {
    let mut s = store();
    let e = epic(&mut s, "e");
    let a = task(&mut s, "a", &e);
    let b = task(&mut s, "b", &a);
    let c = task(&mut s, "c", &e);
    s.update(&c.id, status(Status::Done)).unwrap();
    let listed = |s: &TaskStore, archived: bool| s.list(&ListFilter { archived, ..Default::default() }).unwrap().into_iter().map(|i| i.id).collect::<Vec<_>>();

    assert!(matches!(s.archive(&e.id), Err(TaskError::Invalid(_))), "an open tree cannot be archived");
    s.update(&e.id, status(Status::Done)).unwrap();
    let updated_before = s.get(&b.id).unwrap().updated_at;
    let (archived, changes) = s.archive(&e.id).unwrap();
    assert!(archived.archived_at.is_some());
    let mut moved = updated_ids(&changes);
    moved.sort();
    assert_eq!(moved, [e.id.clone(), a.id.clone(), b.id.clone(), c.id.clone()], "one event per archived item");
    assert_eq!(s.get(&b.id).unwrap().updated_at, updated_before, "archiving is not an update of the work");
    assert!(listed(&s, false).is_empty());
    assert_eq!(listed(&s, true).len(), 4);

    let (restored, _) = s.restore(&b.id).unwrap();
    assert!(restored.archived_at.is_none());
    let mut shown = listed(&s, false);
    shown.sort();
    assert_eq!(shown, [e.id.clone(), a.id.clone(), b.id.clone()], "b with the items above it; its sibling c stays archived");

    s.archive(&e.id).unwrap();
    s.update(&b.id, status(Status::Open)).unwrap();
    let shown = listed(&s, false);
    assert!(shown.contains(&b.id) && shown.contains(&a.id) && shown.contains(&e.id), "a reopened task shows with its parents");
}

#[test]
fn new_work_under_an_archived_epic_brings_it_back() {
    let mut s = store();
    let e = epic(&mut s, "e");
    s.update(&e.id, status(Status::Done)).unwrap();
    s.archive(&e.id).unwrap();
    task(&mut s, "more", &e);
    assert!(s.get(&e.id).unwrap().archived_at.is_none());
}

#[test]
fn archive_finished_takes_only_whole_old_finished_trees() {
    let counter = Arc::new(AtomicI64::new(0));
    let clock = counter.clone();
    let mut next_id = 0u32;
    let mut s = TaskStore::open_in_memory().unwrap().with_clock(move || Timestamp(clock.load(Ordering::SeqCst))).with_ids(move |prefix| {
        next_id += 1;
        format!("{prefix}{next_id:03}")
    });
    counter.store(100, Ordering::SeqCst);
    let old = epic(&mut s, "old");
    task(&mut s, "done", &old);
    s.update(&old.id, status(Status::Done)).unwrap();
    let mixed = epic(&mut s, "mixed");
    let finished = task(&mut s, "finished", &mixed);
    s.update(&finished.id, status(Status::Cancelled)).unwrap();
    counter.store(200, Ordering::SeqCst);
    let recent = epic(&mut s, "recent");
    s.update(&recent.id, status(Status::Done)).unwrap();

    let changes = s.archive_finished(Timestamp(150)).unwrap();
    assert_eq!(updated_ids(&changes).len(), 2, "the old epic and its task");
    assert!(s.get(&old.id).unwrap().archived_at.is_some());
    assert!(s.get(&finished.id).unwrap().archived_at.is_none(), "a finished task under an open epic stays in view");
    assert!(s.get(&recent.id).unwrap().archived_at.is_none());
    assert!(s.archive_finished(Timestamp(150)).unwrap().is_empty(), "nothing twice");
}

fn move_to(parent: &Item) -> ItemUpdate {
    ItemUpdate { parent_id: Some(parent.id.clone()), ..Default::default() }
}

#[test]
fn moving_a_task_takes_its_subtree_and_keeps_ids_and_comments() {
    let mut s = store();
    let first = epic(&mut s, "first");
    let second = epic(&mut s, "second");
    let target = task(&mut s, "target", &second);
    let moved = task(&mut s, "moved", &first);
    let child = task(&mut s, "child", &moved);
    let grandchild = task(&mut s, "grandchild", &child);
    s.comment(&moved.id, "keep me", Default::default()).unwrap();

    let (after, changes) = s.update(&moved.id, move_to(&target)).unwrap();
    assert_eq!((after.id.as_str(), after.parent_id.as_str(), after.epic_id.as_str(), after.depth), (moved.id.as_str(), target.id.as_str(), second.id.as_str(), 2));
    let child = s.get(&child.id).unwrap();
    assert_eq!((child.parent_id.as_str(), child.epic_id.as_str(), child.depth), (moved.id.as_str(), second.id.as_str(), 3));
    let grandchild = s.get(&grandchild.id).unwrap();
    assert_eq!((grandchild.epic_id.as_str(), grandchild.depth), (second.id.as_str(), 4));
    assert_eq!(s.comments(&moved.id).unwrap().len(), 1);
    let updated = updated_ids(&changes);
    assert_eq!(updated[0], moved.id);
    for id in [&child.id, &grandchild.id, &first.id, &target.id] {
        assert!(updated.contains(id), "{id} must be in {updated:?}");
    }

    let (back, _) = s.update(&moved.id, move_to(&first)).unwrap();
    assert_eq!((back.epic_id.as_str(), back.depth), (first.id.as_str(), 1));
    assert_eq!(s.get(&grandchild.id).unwrap().depth, 3);
}

#[test]
fn a_move_under_itself_or_its_subtree_is_a_cycle_and_changes_nothing() {
    let mut s = store();
    let e = epic(&mut s, "e");
    let a = task(&mut s, "a", &e);
    let b = task(&mut s, "b", &a);
    for parent in [&a, &b] {
        let refused = ItemUpdate { parent_id: Some(parent.id.clone()), title: Some("renamed".into()), ..Default::default() };
        assert!(matches!(s.update(&a.id, refused), Err(TaskError::ParentCycle { .. })));
    }
    let a = s.get(&a.id).unwrap();
    assert_eq!((a.parent_id.as_str(), a.title.as_str()), (e.id.as_str(), "a"));
}

#[test]
fn an_epic_stays_a_root_and_a_task_keeps_a_parent() {
    let mut s = store();
    let e = epic(&mut s, "e");
    let other = epic(&mut s, "other");
    let t = task(&mut s, "t", &other);
    assert!(matches!(s.update(&e.id, move_to(&t)), Err(TaskError::Invalid(_))));
    assert!(matches!(s.update(&t.id, ItemUpdate { parent_id: Some(String::new()), ..Default::default() }), Err(TaskError::Invalid(_))));
    assert!(matches!(s.update(&t.id, ItemUpdate { parent_id: Some("t-missing".into()), ..Default::default() }), Err(TaskError::NotFound(_))));
}

#[test]
fn a_move_past_the_depth_limit_is_refused() {
    let mut s = store();
    let e = epic(&mut s, "e");
    let mut deep = task(&mut s, "1", &e);
    for n in 2..=10 {
        deep = task(&mut s, &n.to_string(), &deep);
    }
    let other = task(&mut s, "other", &e);
    let leaf = task(&mut s, "leaf", &other);
    assert!(matches!(s.update(&other.id, move_to(&deep)), Err(TaskError::Invalid(_))));
    assert_eq!(s.get(&leaf.id).unwrap().depth, 2);
}

#[test]
fn moving_open_work_under_an_archived_parent_brings_it_back_into_view() {
    let mut s = store();
    let done = epic(&mut s, "done");
    let old = task(&mut s, "old", &done);
    s.update(&old.id, status(Status::Done)).unwrap();
    s.update(&done.id, status(Status::Done)).unwrap();
    s.archive(&done.id).unwrap();
    let live = epic(&mut s, "live");
    let open = task(&mut s, "open", &live);
    s.update(&open.id, move_to(&old)).unwrap();
    assert!(s.get(&done.id).unwrap().archived_at.is_none());
    assert!(s.get(&old.id).unwrap().archived_at.is_none());
}

fn group_value(value: &str, label: Option<&str>) -> GroupValue {
    GroupValue { value: value.into(), label: label.map(String::from) }
}

#[test]
fn a_declared_namespace_keeps_its_value_order_and_labels() {
    let mut s = store();
    assert!(s.task_groups().unwrap().is_empty());
    let set = s.set_task_group("stage", &[group_value("todo", Some("To do")), group_value("doing", None), group_value("done", Some("Done"))]).unwrap();
    assert_eq!(s.task_groups().unwrap(), vec![set.clone()]);
    assert_eq!(set.values.iter().map(|v| v.value.as_str()).collect::<Vec<_>>(), ["todo", "doing", "done"]);
    assert_eq!(set.values[0].label.as_deref(), Some("To do"));
    assert_eq!(set.values[1].label, None);
}

#[test]
fn setting_a_namespace_again_replaces_the_whole_record() {
    let mut s = store();
    s.set_task_group("stage", &[group_value("a", None), group_value("b", None)]).unwrap();
    s.set_task_group("stage", &[group_value("c", None)]).unwrap();
    let groups = s.task_groups().unwrap();
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].values, vec![group_value("c", None)]);
}

#[test]
fn namespaces_and_values_compare_without_case_and_the_spelling_becomes_the_label() {
    let mut s = store();
    s.set_task_group("Stage", &[group_value("Todo", None), group_value("DOING", Some("In flight"))]).unwrap();
    let group = &s.task_groups().unwrap()[0];
    assert_eq!(group.namespace, "stage");
    assert_eq!(group.values, vec![group_value("todo", Some("Todo")), group_value("doing", Some("In flight"))]);
    s.set_task_group("STAGE", &[group_value("x", None)]).unwrap();
    assert_eq!(s.task_groups().unwrap().len(), 1, "STAGE is the record of stage");
    s.delete_task_group("Stage").unwrap();
    assert!(s.task_groups().unwrap().is_empty());
    assert!(matches!(s.delete_task_group("stage"), Err(TaskError::NotFound(_))));
}

#[test]
fn a_namespace_and_its_values_must_fit_in_a_tag() {
    let mut s = store();
    let refused = |s: &mut TaskStore, ns: &str, values: &[GroupValue]| matches!(s.set_task_group(ns, values), Err(TaskError::Invalid(_)));
    assert!(refused(&mut s, "", &[group_value("a", None)]));
    assert!(refused(&mut s, "a/b", &[group_value("a", None)]));
    assert!(refused(&mut s, "a,b", &[group_value("a", None)]));
    assert!(refused(&mut s, "stage", &[]));
    assert!(refused(&mut s, "stage", &[group_value("", None)]));
    assert!(refused(&mut s, "stage", &[group_value("a/b", None)]));
    assert!(refused(&mut s, "stage", &[group_value("a,b", None)]));
    assert!(refused(&mut s, "stage", &[group_value("a", None), group_value("A", None)]));
    assert!(refused(&mut s, "stage", &[group_value(&"x".repeat(35), None)]), "stage/ plus 35 is 41");
    s.set_task_group("stage", &[group_value(&"x".repeat(34), None)]).unwrap();
    assert!(s.task_groups().unwrap().len() == 1);
}

#[test]
fn declared_namespaces_belong_to_the_local_machine() {
    let mut s = store();
    s.set_task_group("stage", &[group_value("a", None)]).unwrap();
    let machines: Vec<String> = s.conn_for_test().prepare("SELECT machine FROM task_groups").unwrap().query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect();
    assert_eq!(machines, ["local"]);
}

fn assign(s: &mut TaskStore, item: &Item, session: &str) {
    s.update(&item.id, ItemUpdate { session_id: Some(session.into()), ..Default::default() }).unwrap();
}

fn tree_titles(s: &TaskStore, session: &str) -> (Vec<String>, Vec<String>) {
    let tree = s.session_tree(session).unwrap();
    let above = tree.iter().filter(|i| !tree.iter().any(|other| other.id == i.parent_id)).filter_map(|i| i.epic_title.clone()).collect();
    (tree.into_iter().map(|i| i.title).collect(), above)
}

#[test]
fn a_sessions_tree_is_what_it_is_assigned_and_everything_under_it() {
    let mut s = store();
    let e = epic(&mut s, "epic");
    let parent = task(&mut s, "parent", &e);
    let mine = task(&mut s, "mine", &parent);
    let below = task(&mut s, "below", &mine);
    task(&mut s, "deepest", &below);
    task(&mut s, "sibling", &parent);
    let elsewhere = epic(&mut s, "elsewhere");
    task(&mut s, "not mine", &elsewhere);
    assign(&mut s, &mine, "s-1");
    assign(&mut s, &below, "s-2");

    assert_eq!(tree_titles(&s, "s-1"), (vec!["mine".into(), "below".into(), "deepest".into()], vec!["epic".into()]), "neither the parent nor the sibling, and of the epic its title");
    assert_eq!(tree_titles(&s, "s-2"), (vec!["below".into(), "deepest".into()], vec!["epic".into()]));
}

#[test]
fn an_epic_assigned_to_the_session_is_in_its_tree_and_not_above_it() {
    let mut s = store();
    let e = epic(&mut s, "epic");
    let a = task(&mut s, "a", &e);
    assign(&mut s, &e, "s-1");
    assign(&mut s, &a, "s-1");
    assert_eq!(tree_titles(&s, "s-1"), (vec!["epic".into(), "a".into()], vec![]), "each once");
}

#[test]
fn an_empty_session_has_no_tree_although_unassigned_items_hold_an_empty_one() {
    let mut s = store();
    let e = epic(&mut s, "epic");
    task(&mut s, "a", &e);
    assert_eq!(s.session_tree("").unwrap(), []);
    assert_eq!(s.session_tree("s-none").unwrap(), []);
}

#[test]
fn a_task_leaves_the_tree_when_it_is_unassigned_moved_out_or_archived() {
    let mut s = store();
    let (e, other) = (epic(&mut s, "epic"), epic(&mut s, "other"));
    let mine = task(&mut s, "mine", &e);
    let moved = task(&mut s, "moved", &mine);
    let finished = task(&mut s, "finished", &mine);
    assign(&mut s, &mine, "s-1");
    assert_eq!(tree_titles(&s, "s-1").0, ["mine", "moved", "finished"]);

    s.update(&moved.id, ItemUpdate { parent_id: Some(other.id.clone()), ..Default::default() }).unwrap();
    assert_eq!(tree_titles(&s, "s-1"), (vec!["mine".into(), "finished".into()], vec!["epic".into()]));

    s.update(&finished.id, status(Status::Done)).unwrap();
    assert_eq!(tree_titles(&s, "s-1").0, ["mine", "finished"], "a finished task stays until it is archived");
    s.archive(&finished.id).unwrap();
    assert_eq!(tree_titles(&s, "s-1").0, ["mine"]);

    assign(&mut s, &mine, "");
    assert_eq!(s.session_tree("s-1").unwrap(), []);
}

#[test]
fn the_words_of_an_item_are_its_text_and_its_newest_comments_oldest_first() {
    let mut s = store();
    let e = epic(&mut s, "epic");
    for n in 0..4 {
        s.comment(&e.id, &format!("c{n}"), Default::default()).unwrap();
    }
    let words = s.words(&e.id, 2).unwrap();
    assert_eq!((words.comments.iter().map(|(text, _)| text.as_str()).collect::<Vec<_>>(), words.total), (vec!["c2", "c3"], 4));
    assert_eq!(words.desc, e.desc);
    assert!(s.words("t-none", 2).is_err());
}
