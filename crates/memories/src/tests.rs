use std::sync::Arc;
use std::sync::atomic::{AtomicI64, AtomicU32, Ordering};

use serde_json::{Map, json};

use crate::*;

fn store() -> MemoryStore {
    let clock = Arc::new(AtomicI64::new(1_000));
    let ids = Arc::new(AtomicU32::new(0));
    MemoryStore::open_in_memory().unwrap().with_clock(move || Timestamp(clock.fetch_add(1_000, Ordering::SeqCst))).with_ids(move |prefix| format!("{prefix}{:04}", ids.fetch_add(1, Ordering::SeqCst)))
}

fn human() -> Author {
    Author { kind: AuthorKind::Human, agent: String::new(), session: String::new(), user: "hayden".into() }
}

fn new(title: &str) -> NewMemory {
    NewMemory {
        scope: "repo/hay-kot/ktrlr".into(),
        title: title.into(),
        body: "The relay needs an absolute path.".into(),
        kind: "hazard".into(),
        status: String::new(),
        paths: vec!["crates/ktrlr-daemon/src/machines/**".into()],
        tags: vec!["project/remote".into()],
        cites: vec![Cite { path: "crates/ktrlr-daemon/src/machines/relay.rs".into(), quote: "daemon stdio".into() }],
        links: vec![NewLink { rel: "source".into(), kind: LinkKind::Pr, target: "hay-kot/ktrlr#181".into(), path: String::new() }],
        author: human(),
        visibility: Visibility::Shared,
        props: Map::new(),
    }
}

fn feedback(verdict: &str) -> NewFeedback {
    NewFeedback { verdict: verdict.into(), note: String::new(), by_kind: AuthorKind::Human, by: "hayden".into(), use_id: String::new() }
}

#[test]
fn an_added_memory_reads_back_with_its_parts() {
    let mut store = store();
    let (memory, change) = store.add(new("Remote ktrl path must be absolute"), None).unwrap();
    assert_eq!(memory.id, "mem-0000");
    assert_eq!((memory.machine.as_str(), memory.status.as_str(), memory.score), ("local", "active", 0));
    assert_eq!(memory.paths, ["crates/ktrlr-daemon/src/machines/**"]);
    assert_eq!(memory.tags, ["project/remote"]);
    assert_eq!(memory.cites[0].quote, "daemon stdio");
    assert!(matches!(change, Change::Created(_)));
    let links = store.links(&memory.id).unwrap();
    assert_eq!((links[0].kind, links[0].target.as_str(), links[0].by.as_str()), (LinkKind::Pr, "hay-kot/ktrlr#181", "hayden"));
    assert_eq!(store.get(&memory.id).unwrap(), memory);
}

#[test]
fn a_copy_keeps_its_id_once() {
    let mut store = store();
    store.add(new("one"), Some("mem-keep0001")).unwrap();
    assert!(matches!(store.add(new("two"), Some("mem-keep0001")), Err(MemoryError::Invalid(_))));
}

#[test]
fn bad_input_is_refused() {
    let mut store = store();
    let cases: Vec<(&str, Box<dyn Fn(&mut NewMemory)>)> = vec![
        ("empty title", Box::new(|m| m.title = " ".into())),
        ("long title", Box::new(|m| m.title = "x".repeat(121))),
        ("long body", Box::new(|m| m.body = "x".repeat(2001))),
        ("empty kind", Box::new(|m| m.kind = String::new())),
        ("absolute path", Box::new(|m| m.paths = vec!["/etc/**".into()])),
        ("escaping path", Box::new(|m| m.paths = vec!["../other/**".into()])),
        ("comma tag", Box::new(|m| m.tags = vec!["a,b".into()])),
        ("empty quote", Box::new(|m| m.cites[0].quote = String::new())),
        ("drive link with no path", Box::new(|m| m.links = vec![NewLink { rel: "source".into(), kind: LinkKind::Drive, target: "local/drive/x".into(), path: String::new() }])),
    ];
    for (what, change) in cases {
        let mut memory = new("ok");
        change(&mut memory);
        assert!(matches!(store.add(memory, None), Err(MemoryError::Invalid(_))), "{what}");
    }
    assert!(store.list(&ListFilter::default()).unwrap().is_empty(), "a refused add stores nothing");
}

#[test]
fn a_secret_anywhere_is_refused() {
    let mut store = store();
    let token = "ghp_aBcDeFgHiJkLmNoPqRsTuVwXyZ0123456789";
    let mut in_body = new("ok");
    in_body.body = format!("CI uses {token}");
    assert!(matches!(store.add(in_body, None), Err(MemoryError::SecretSuspected(what, _)) if what == "the body"));
    let mut in_props = new("ok");
    in_props.props.insert("note".into(), json!(format!("token {token}")));
    assert!(matches!(store.add(in_props, None), Err(MemoryError::SecretSuspected(..))));
    let (memory, _) = store.add(new("ok"), None).unwrap();
    let update = MemoryUpdate { title: Some(format!("see {token}")), ..Default::default() };
    assert!(matches!(store.update(&memory.id, "hayden", update), Err(MemoryError::SecretSuspected(..))));
    let note = NewFeedback { note: format!("password = {}", "hunter2hunter2"), ..feedback("wrong") };
    assert!(matches!(store.add_feedback(&memory.id, note), Err(MemoryError::SecretSuspected(..))));
}

#[test]
fn lists_filter_together_newest_first() {
    let mut store = store();
    let (a, _) = store.add(new("a"), None).unwrap();
    let mut other = new("b");
    other.scope = "repo/hay-kot/hive".into();
    other.paths = Vec::new();
    other.tags = Vec::new();
    other.author.kind = AuthorKind::Agent;
    let (b, _) = store.add(other, None).unwrap();

    let ids = |filter: ListFilter| store.list(&filter).unwrap().into_iter().map(|m| m.id).collect::<Vec<_>>();
    assert_eq!(ids(ListFilter::default()), [b.id.clone(), a.id.clone()]);
    assert_eq!(ids(ListFilter { scope: Some("repo/hay-kot/ktrlr".into()), ..Default::default() }), [a.id.clone()]);
    assert_eq!(ids(ListFilter { tag: Some("PROJECT/remote".into()), ..Default::default() }), [a.id.clone()]);
    assert_eq!(ids(ListFilter { tag: Some("group/home".into()), tag_repos: vec!["hay-kot/hive".into()], ..Default::default() }), [b.id.clone()], "a repo tag reaches its memories");
    assert_eq!(ids(ListFilter { tag: Some("repo/HAY-KOT/hive".into()), ..Default::default() }), [b.id.clone()], "a tag equal to the scope finds it");
    assert_eq!(ids(ListFilter { author_kind: Some(AuthorKind::Agent), ..Default::default() }), [b.id.clone()]);
    assert_eq!(ids(ListFilter { path: Some("crates/ktrlr-daemon/src/machines/relay.rs".into()), ..Default::default() }), [b.id.clone(), a.id.clone()], "no globs covers every path");
    assert_eq!(ids(ListFilter { path: Some("src/main.rs".into()), ..Default::default() }), [b.id.clone()]);
    assert_eq!(ids(ListFilter { ids: vec![a.id.clone()], ..Default::default() }), [a.id.clone()]);
    assert_eq!(ids(ListFilter { limit: 1, ..Default::default() }), [b.id.clone()]);
    assert_eq!(ids(ListFilter { path: Some("src/main.rs".into()), limit: 1, ..Default::default() }), [b.id.clone()]);
}

#[test]
fn feedback_scores_a_memory() {
    let mut store = store();
    let (memory, _) = store.add(new("a"), None).unwrap();
    store.add_feedback(&memory.id, feedback("accurate")).unwrap();
    store.add_feedback(&memory.id, feedback("accurate")).unwrap();
    let (scored, change) = store.add_feedback(&memory.id, feedback("wrong")).unwrap();
    assert!(matches!(change, Change::Updated(_)));
    assert_eq!(scored.score, 0);
    store.add_feedback(&memory.id, feedback("outdated")).unwrap();
    store.add_feedback(&memory.id, feedback("meh")).unwrap();
    assert_eq!(store.get(&memory.id).unwrap().score, -1);
    assert_eq!(store.feedback(&memory.id).unwrap().len(), 5);
    let low = store.list(&ListFilter { score_below: Some(0), ..Default::default() }).unwrap();
    assert_eq!(low.len(), 1);
}

#[test]
fn search_finds_words_and_quotes_operators() {
    let mut store = store();
    let (a, _) = store.add(new("Remote ktrl path must be absolute"), None).unwrap();
    let mut other = new("Drive index rebuilds on start");
    other.body = "The watcher feeds it.".into();
    store.add(other, None).unwrap();
    let found = store.search("absolute relay", &ListFilter::default()).unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].0.id, a.id);
    assert!(found[0].1.contains('['), "a snippet marks the match: {}", found[0].1);
    assert!(store.search("NOT \"(path:*", &ListFilter::default()).is_ok(), "operators are plain words");
    assert!(matches!(store.search("  ", &ListFilter::default()), Err(MemoryError::Invalid(_))));
    store.delete(&a.id).unwrap();
    assert!(store.search("absolute", &ListFilter::default()).unwrap().is_empty(), "a delete takes the index row too");
}

#[test]
fn an_update_records_a_revision_and_a_revert_undoes_it() {
    let mut store = store();
    let (memory, _) = store.add(new("first"), None).unwrap();
    let link = store.links(&memory.id).unwrap().remove(0);
    let update = MemoryUpdate {
        title: Some("second".into()),
        add_tags: vec!["new".into()],
        remove_tags: vec!["project/remote".into()],
        paths: Some(vec!["src/**".into()]),
        props: Some(json!({"acme.n": 1}).as_object().unwrap().clone()),
        add_links: vec![NewLink { rel: "see_also".into(), kind: LinkKind::Memory, target: "mem-other001".into(), path: String::new() }],
        remove_links: vec![link.id.clone()],
        ..Default::default()
    };
    let (updated, _) = store.update(&memory.id, "agent-1", update).unwrap();
    assert_eq!((updated.title.as_str(), updated.tags.clone(), updated.paths.clone()), ("second", vec!["new".to_owned()], vec!["src/**".to_owned()]));
    assert_eq!(store.links(&memory.id).unwrap().iter().map(|l| l.target.as_str()).collect::<Vec<_>>(), ["mem-other001"]);
    let revisions = store.revisions(&memory.id).unwrap();
    assert_eq!((revisions.len(), revisions[0].rev, revisions[0].by.as_str()), (1, 1, "agent-1"));
    assert_eq!(revisions[0].before["title"], "first");

    store.update(&memory.id, "agent-1", MemoryUpdate { body: Some("changed".into()), ..Default::default() }).unwrap();
    let (reverted, _) = store.revert(&memory.id, "hayden", 1).unwrap();
    assert_eq!((reverted.title.as_str(), reverted.body.as_str()), ("first", memory.body.as_str()));
    assert_eq!((reverted.tags.clone(), reverted.paths.clone(), reverted.props.clone()), (memory.tags.clone(), memory.paths.clone(), memory.props.clone()));
    assert_eq!(store.links(&memory.id).unwrap().iter().map(|l| l.target.as_str()).collect::<Vec<_>>(), ["hay-kot/ktrlr#181"]);
    let revisions = store.revisions(&memory.id).unwrap();
    assert_eq!(revisions.len(), 3, "the revert is a revision of its own");
    assert_eq!(revisions[2].before["title"], "second");
    assert!(matches!(store.revert(&memory.id, "hayden", 9), Err(MemoryError::NotFound(_))));
}

#[test]
fn an_empty_or_unchanged_update_is_handled() {
    let mut store = store();
    let (memory, _) = store.add(new("first"), None).unwrap();
    assert!(matches!(store.update(&memory.id, "x", MemoryUpdate::default()), Err(MemoryError::Invalid(_))));
    store.update(&memory.id, "x", MemoryUpdate { title: Some("first".into()), ..Default::default() }).unwrap();
    assert!(store.revisions(&memory.id).unwrap().is_empty(), "a change to the same value records nothing");
}

#[test]
fn retire_and_restore_keep_the_memory() {
    let mut store = store();
    let (memory, _) = store.add(new("first"), None).unwrap();
    assert!(matches!(store.retire(&memory.id, "hayden", " "), Err(MemoryError::Invalid(_))));
    let (retired, _) = store.retire(&memory.id, "hayden", "the relay was rewritten").unwrap();
    assert_eq!(retired.status, "retired");
    assert_eq!(retired.retired.as_ref().map(|r| r.reason.as_str()), Some("the relay was rewritten"));
    assert!(store.list(&ListFilter { status: Some("active".into()), ..Default::default() }).unwrap().is_empty());
    let (restored, _) = store.restore(&memory.id, "hayden").unwrap();
    assert_eq!((restored.status.as_str(), restored.retired.is_none()), ("active", true));
    assert!(matches!(store.restore(&memory.id, "hayden"), Err(MemoryError::Invalid(_))));

    store.retire(&memory.id, "hayden", "again").unwrap();
    let (back, _) = store.revert(&memory.id, "hayden", 3).unwrap();
    assert_eq!((back.status.as_str(), back.retired.is_none()), ("active", true), "a revert undoes a retire");
}

#[test]
fn delete_removes_every_part() {
    let mut store = store();
    let (memory, _) = store.add(new("first"), None).unwrap();
    store.add_feedback(&memory.id, feedback("accurate")).unwrap();
    store.update(&memory.id, "x", MemoryUpdate { title: Some("second".into()), ..Default::default() }).unwrap();
    assert!(matches!(store.delete(&memory.id).unwrap(), Change::Deleted(m) if m.id == memory.id));
    assert!(matches!(store.get(&memory.id), Err(MemoryError::NotFound(_))));
    for table in ["memory_paths", "memory_tags", "memory_cites", "memory_links", "memory_feedback", "memory_revisions", "memory_fts"] {
        let count: i64 = store.conn_for_test().query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| row.get(0)).unwrap();
        assert_eq!(count, 0, "{table}");
    }
}

#[test]
fn a_newer_database_is_refused() {
    let dir = std::env::temp_dir().join(format!("ktrlr-memories-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("memories.db");
    MemoryStore::open(&path).unwrap();
    rusqlite::Connection::open(&path).unwrap().pragma_update(None, "user_version", 99).unwrap();
    assert!(matches!(MemoryStore::open(&path), Err(MemoryError::Open(ktrlr_kernel::db::OpenError::TooNew { found: 99, .. }))));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_private_memory_shows_only_in_its_owners_lists() {
    let mut store = store();
    let (shared, _) = store.add(new("Shared lesson"), None).unwrap();
    let (private, _) = store.add(NewMemory { visibility: Visibility::Private, ..new("My own preference") }, None).unwrap();
    assert_eq!(private.visibility, Visibility::Private);
    let ids = |store: &MemoryStore, viewer: Option<&str>| store.list(&ListFilter { viewer: viewer.map(str::to_owned), ..ListFilter::default() }).unwrap().into_iter().map(|m| m.id).collect::<Vec<_>>();
    let mut owner = ids(&store, Some("hayden"));
    owner.sort();
    assert_eq!(owner, [shared.id.clone(), private.id.clone()]);
    assert_eq!(ids(&store, Some("other")), [shared.id.clone()]);
    assert_eq!(ids(&store, None).len(), 2, "no viewer leaves every memory in");
    let found = store.search("preference", &ListFilter { viewer: Some("other".into()), ..ListFilter::default() }).unwrap();
    assert!(found.is_empty(), "search hides it too");

    let (shown, _) = store.update(&private.id, "hayden", MemoryUpdate { visibility: Some(Visibility::Shared), ..MemoryUpdate::default() }).unwrap();
    assert_eq!(shown.visibility, Visibility::Shared);
    assert_eq!(ids(&store, Some("other")).len(), 2);
    let (back, _) = store.revert(&private.id, "hayden", 1).unwrap();
    assert_eq!(back.visibility, Visibility::Private, "a revert restores the visibility");

    let theirs = Author { user: "other".into(), ..human() };
    let (their_own, _) = store.add(NewMemory { visibility: Visibility::Private, author: theirs, ..new("Their preference") }, None).unwrap();
    let owned = |owner: &str| {
        let mut ids: Vec<_> = store.list(&ListFilter { owner: Some(owner.into()), ..ListFilter::default() }).unwrap().into_iter().map(|m| m.id).collect();
        ids.sort();
        ids
    };
    assert_eq!(owned("hayden"), [shared.id.clone(), private.id.clone()], "owner lists a user's own memories, shared and private");
    assert_eq!(owned("other"), [their_own.id.clone()]);

    let nobody = Author { user: String::new(), ..human() };
    let refused = store.add(NewMemory { visibility: Visibility::Private, author: nobody, ..new("Ownerless") }, None).unwrap_err();
    assert!(matches!(refused, MemoryError::Invalid(_)), "{refused}");
}

#[test]
fn admits_agrees_with_the_stores_list() {
    let mut store = store();
    store.add(new("a"), None).unwrap();
    let mut other = new("b");
    other.scope = "repo/hay-kot/hive".into();
    other.paths = Vec::new();
    other.tags = Vec::new();
    other.author.kind = AuthorKind::Agent;
    let (b, _) = store.add(other, None).unwrap();
    store.add(NewMemory { visibility: Visibility::Private, kind: "convention".into(), ..new("c") }, None).unwrap();
    store.add(NewMemory { scope: "project/ktrlr".into(), paths: Vec::new(), ..new("p") }, None).unwrap();
    store.add(NewMemory { scope: "user/other".into(), paths: Vec::new(), author: Author { user: "other".into(), ..human() }, ..new("o") }, None).unwrap();
    let (d, _) = store.add(new("d"), None).unwrap();
    store.retire(&d.id, "hayden", "replaced").unwrap();
    store.add_feedback(&b.id, feedback("wrong")).unwrap();

    let every = store.list(&ListFilter::default()).unwrap();
    let filters = [
        ListFilter::default(),
        ListFilter { scope: Some("REPO/HAY-KOT/ktrlr".into()), ..Default::default() },
        ListFilter { scope: Some("repo/hay-kot/hive".into()), ..Default::default() },
        ListFilter { scope: Some("repo/*".into()), ..Default::default() },
        ListFilter { scope: Some("REPO/*".into()), ..Default::default() },
        ListFilter { scope: Some("project/*".into()), ..Default::default() },
        ListFilter { scope: Some("project/ktrlr".into()), ..Default::default() },
        ListFilter { tag: Some("PROJECT/ktrlr".into()), ..Default::default() },
        ListFilter { tag: Some("repo/hay-kot/hive".into()), ..Default::default() },
        ListFilter { tag: Some("PROJECT/remote".into()), ..Default::default() },
        ListFilter { tag: Some("group/home".into()), tag_repos: vec!["hay-kot/hive".into()], ..Default::default() },
        ListFilter { kind: Some("Convention".into()), ..Default::default() },
        ListFilter { status: Some("active".into()), ..Default::default() },
        ListFilter { status: Some("retired".into()), ..Default::default() },
        ListFilter { author_kind: Some(AuthorKind::Agent), ..Default::default() },
        ListFilter { path: Some("src/main.rs".into()), ..Default::default() },
        ListFilter { path: Some("crates/ktrlr-daemon/src/machines/relay.rs".into()), ..Default::default() },
        ListFilter { ids: vec![b.id.clone(), d.id.clone()], ..Default::default() },
        ListFilter { score_below: Some(0), ..Default::default() },
        ListFilter { viewer: Some("hayden".into()), ..Default::default() },
        ListFilter { viewer: Some("other".into()), ..Default::default() },
        ListFilter { owner: Some("hayden".into()), ..Default::default() },
        ListFilter { owner: Some("other".into()), ..Default::default() },
        ListFilter { scope: Some("user/*".into()), ..Default::default() },
    ];
    for filter in filters {
        let want: Vec<String> = store.list(&filter).unwrap().into_iter().map(|m| m.id).collect();
        let got: Vec<String> = every
            .iter()
            .filter(|m| {
                filter.admits(&Listed {
                    id: &m.id,
                    scope: &m.scope,
                    kind: &m.kind,
                    status: &m.status,
                    author_kind: m.author.kind,
                    author_user: &m.author.user,
                    visibility: m.visibility,
                    tags: &m.tags,
                    paths: &m.paths,
                    score: m.score,
                    approved: m.approved.is_some(),
                })
            })
            .map(|m| m.id.clone())
            .collect();
        assert_eq!(got, want, "{filter:?}");
    }
}

#[test]
fn scopes_are_checked_by_kind_and_paths_need_a_repo() {
    let mut store = store();
    for good in ["global", "repo/grafana/loki", "workspace/homelab", "workspace//home/me/notes", "project/ktrlr", "user/hayden", "service/billing", " project/ktrlr "] {
        let paths = if good.trim().starts_with("repo/") { new("x").paths } else { Vec::new() };
        let (memory, _) = store.add(NewMemory { scope: good.into(), paths, ..new("x") }, None).unwrap();
        assert_eq!(memory.scope, good.trim());
    }
    for bad in ["", "  ", "loki", "/x", "repo/loki", "repo/a/b/c", "repo/a/", "workspace/", "project/", "project/a/b", "user/", "user/a/b", "user", "service/", "a b/c", "repo/a b/c"] {
        let refused = store.add(NewMemory { scope: bad.into(), paths: Vec::new(), ..new("x") }, None).unwrap_err();
        assert!(matches!(refused, MemoryError::Invalid(_)), "{bad:?}: {refused}");
    }
    let refused = store.add(NewMemory { scope: "global".into(), ..new("x") }, None).unwrap_err();
    assert!(refused.to_string().contains("paths"), "{refused}");

    let (memory, _) = store.add(new("y"), None).unwrap();
    let to_global = MemoryUpdate { scope: Some("global".into()), ..Default::default() };
    assert!(matches!(store.update(&memory.id, "hayden", to_global), Err(MemoryError::Invalid(_))), "paths stay and global has none");
    let (moved, _) = store.update(&memory.id, "hayden", MemoryUpdate { scope: Some("project/ktrlr".into()), paths: Some(Vec::new()), ..Default::default() }).unwrap();
    assert_eq!((moved.scope.as_str(), moved.paths.len()), ("project/ktrlr", 0));
    let with_paths = MemoryUpdate { paths: Some(vec!["src/**".into()]), ..Default::default() };
    assert!(matches!(store.update(&memory.id, "hayden", with_paths), Err(MemoryError::Invalid(_))));
    let (back, _) = store.revert(&memory.id, "hayden", 1).unwrap();
    assert_eq!(back.scope, "repo/hay-kot/ktrlr", "a revert restores the scope");
}

#[test]
fn an_approval_is_set_once_taken_back_and_filters_lists() {
    let mut store = store();
    let (memory, _) = store.add(new("approved"), None).unwrap();
    store.add(new("plain"), None).unwrap();
    let (approved, change) = store.approve(&memory.id, "hayden", ApproverKind::Person, true).unwrap();
    assert!(matches!(change, Change::Updated(_)));
    let approval = approved.approved.clone().expect("approved");
    assert_eq!((approval.by.as_str(), approval.kind), ("hayden", ApproverKind::Person));
    assert_eq!(approved.score, memory.score, "an approval is not feedback");
    assert!(store.revisions(&memory.id).unwrap().is_empty(), "nor a revision");
    assert!(matches!(store.approve(&memory.id, "hayden", ApproverKind::Person, true), Err(MemoryError::Invalid(_))), "approving twice is refused");
    let titles = |store: &MemoryStore, approved: Option<bool>| store.list(&ListFilter { approved, ..ListFilter::default() }).unwrap().into_iter().map(|m| m.title).collect::<Vec<_>>();
    assert_eq!(titles(&store, Some(true)), ["approved"]);
    assert_eq!(titles(&store, Some(false)), ["plain"]);
    let (taken_back, _) = store.approve(&memory.id, "hayden", ApproverKind::Person, false).unwrap();
    assert_eq!(taken_back.approved, None);
    assert!(matches!(store.approve(&memory.id, "hayden", ApproverKind::Person, false), Err(MemoryError::Invalid(_))), "nothing to take back");
}

#[test]
fn an_agent_approval_records_its_kind_and_taking_it_back_clears_it() {
    let mut store = store();
    let (memory, _) = store.add(new("checked"), None).unwrap();
    let approval = store.approve(&memory.id, "s-1", ApproverKind::Agent, true).unwrap().0.approved.expect("approved");
    assert_eq!((approval.by.as_str(), approval.kind), ("s-1", ApproverKind::Agent));
    assert_eq!(store.get(&memory.id).unwrap().approved.unwrap().kind, ApproverKind::Agent, "the kind is stored");
    store.approve(&memory.id, "s-1", ApproverKind::Agent, false).unwrap();
    let again = store.approve(&memory.id, "hayden", ApproverKind::Person, true).unwrap().0.approved.expect("approved");
    assert_eq!(again.kind, ApproverKind::Person);
}

#[test]
fn an_approval_from_before_approver_kinds_reads_back_as_a_person() {
    let dir = std::env::temp_dir().join(format!("ktrlr-memories-v2-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("memories.db");
    let _ = std::fs::remove_file(&path);
    {
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch(crate::store::SCHEMA).unwrap();
        conn.execute_batch("ALTER TABLE memories ADD COLUMN approved_at INTEGER NOT NULL DEFAULT 0; ALTER TABLE memories ADD COLUMN approved_by TEXT NOT NULL DEFAULT '';").unwrap();
        conn.execute_batch(crate::store::USES).unwrap();
        conn.pragma_update(None, "user_version", 3).unwrap();
        conn.execute(
            "INSERT INTO memories (id, scope, title, kind, author_kind, created_at, updated_at, approved_at, approved_by) VALUES ('mem-old', 'global', 'Old', 'fact', 'human', 1, 1, 5, 'sam')",
            [],
        )
        .unwrap();
        conn.execute("INSERT INTO memories (id, scope, title, kind, author_kind, created_at, updated_at) VALUES ('mem-plain', 'global', 'Plain', 'fact', 'human', 1, 1)", []).unwrap();
    }
    let store = MemoryStore::open(&path).unwrap();
    let approval = store.get("mem-old").unwrap().approved.expect("still approved");
    assert_eq!((approval.by.as_str(), approval.kind), ("sam", ApproverKind::Person));
    assert_eq!(store.get("mem-plain").unwrap().approved, None);
    drop(store);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_first_version_database_gains_approvals_and_keeps_its_memories() {
    let dir = std::env::temp_dir().join(format!("ktrlr-memories-v1-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("memories.db");
    let _ = std::fs::remove_file(&path);
    {
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch(crate::store::SCHEMA).unwrap();
        conn.pragma_update(None, "user_version", 1).unwrap();
        conn.execute("INSERT INTO memories (id, scope, title, kind, author_kind, created_at, updated_at) VALUES ('mem-old', 'global', 'Old', 'fact', 'human', 1, 1)", []).unwrap();
    }
    let mut store = MemoryStore::open(&path).unwrap();
    assert_eq!(store.get("mem-old").unwrap().approved, None);
    assert!(store.approve("mem-old", "hayden", ApproverKind::Person, true).unwrap().0.approved.is_some());
    drop(store);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn renaming_a_scope_moves_its_memories_with_a_revision_each_and_leaves_other_scopes() {
    let mut store = store();
    let in_scope = |scope: &str| NewMemory { scope: scope.into(), paths: Vec::new(), cites: Vec::new(), ..new(scope) };
    let (home, _) = store.add(in_scope("workspace/home"), None).unwrap();
    let (homes, _) = store.add(in_scope("workspace/homes"), None).unwrap();
    let (lab, _) = store.add(in_scope("workspace/lab"), None).unwrap();

    let changes = store.rename_scope("workspace/home", "workspace/lab", "ktrl").unwrap();
    assert_eq!(changes.len(), 1);
    assert_eq!(store.get(&home.id).unwrap().scope, "workspace/lab");
    assert_eq!(store.get(&homes.id).unwrap().scope, "workspace/homes", "a scope that only starts the same stays");
    assert_eq!(store.get(&lab.id).unwrap().scope, "workspace/lab", "a memory already in the target stays");
    let revisions = store.revisions(&home.id).unwrap();
    assert_eq!((revisions.len(), revisions[0].by.as_str(), revisions[0].before["scope"].as_str()), (1, "ktrl", Some("workspace/home")));

    assert!(store.rename_scope("workspace/lab", "workspace/lab", "ktrl").unwrap().is_empty());
    assert!(matches!(store.rename_scope("workspace/lab", "workspace/", "ktrl"), Err(MemoryError::Invalid(_))));
    assert_eq!(store.get(&lab.id).unwrap().scope, "workspace/lab", "a refused rename changes nothing");
}

fn used(memory: &str, op: UseOp, session: &str) -> NewUse {
    NewUse { memory_id: memory.into(), op, session: session.into(), repo: "hay-kot/ktrlr".into(), workspace: String::new(), context: json!({"rank": 3}) }
}

#[test]
fn a_use_counts_per_op_and_keeps_the_newest_time() {
    let mut s = store();
    let (memory, _) = s.add(new("Relay path"), None).unwrap();
    assert_eq!(s.usage(&memory.id).unwrap(), Usage::default(), "a memory no call returned has no uses");
    let window = std::time::Duration::from_secs(600);
    let ids = s.record_uses(&[used(&memory.id, UseOp::Recall, "s-1"), used(&memory.id, UseOp::Search, ""), used("mem-gone", UseOp::Recall, "s-1")], window, 200).unwrap();
    assert!(ids[0].as_deref().is_some_and(|id| id.starts_with("mu-")) && ids[1].is_some(), "{ids:?}");
    assert_eq!(ids[2], None, "a memory gone since the call records nothing");
    s.record_uses(&[used(&memory.id, UseOp::Recall, "s-2")], window, 200).unwrap();
    let usage = s.usage(&memory.id).unwrap();
    assert_eq!((usage.recalled_count, usage.uses.clone()), (3, UseCounts { recall: 2, search: 1, show: 0 }));
    let newest: i64 = s.conn_for_test().query_row("SELECT MAX(created_at) FROM memory_uses", [], |row| row.get(0)).unwrap();
    assert_eq!(usage.last_recalled_at, Some(Timestamp(newest)));
}

#[test]
fn a_show_by_the_same_session_inside_the_window_counts_once() {
    let mut s = store();
    let (memory, _) = s.add(new("Relay path"), None).unwrap();
    // The test clock moves 1000 ns each time a write reads it, so a 5000 ns window holds the next four calls and not the sixth.
    let window = std::time::Duration::from_nanos(5_000);
    assert!(s.record_uses(&[used(&memory.id, UseOp::Show, "s-1")], window, 200).unwrap()[0].is_some());
    assert_eq!(s.record_uses(&[used(&memory.id, UseOp::Show, "s-1")], window, 200).unwrap(), [None], "the same session again, inside the window");
    assert!(s.record_uses(&[used(&memory.id, UseOp::Show, "s-2")], window, 200).unwrap()[0].is_some(), "another session counts");
    assert!(s.record_uses(&[used(&memory.id, UseOp::Recall, "s-1")], window, 200).unwrap()[0].is_some(), "a recall always counts");
    assert!(
        s.record_uses(&[used(&memory.id, UseOp::Show, "")], window, 200).unwrap()[0].is_some() && s.record_uses(&[used(&memory.id, UseOp::Show, "")], window, 200).unwrap()[0].is_some(),
        "a caller that is no session cannot be told apart, so each show counts"
    );
    assert!(s.record_uses(&[used(&memory.id, UseOp::Show, "s-1")], window, 200).unwrap()[0].is_some(), "after the window it counts again");
    assert_eq!(s.usage(&memory.id).unwrap().uses.show, 5);
}

#[test]
fn uses_page_newest_first_and_a_page_starts_below_the_last_row() {
    let mut s = store();
    let (memory, _) = s.add(new("Relay path"), None).unwrap();
    let (other, _) = s.add(new("Other"), None).unwrap();
    let window = std::time::Duration::ZERO;
    for session in ["s-1", "s-2", "s-3"] {
        s.record_uses(&[used(&memory.id, UseOp::Recall, session), used(&other.id, UseOp::Search, session)], window, 200).unwrap();
    }
    let sessions = |rows: &[MemoryUse]| rows.iter().map(|row| row.session.clone()).collect::<Vec<_>>();
    let first = s.uses(&memory.id, 2, None).unwrap();
    assert_eq!(sessions(&first), ["s-3", "s-2"], "newest first, only this memory's");
    assert_eq!((first[0].op, first[0].repo.as_str(), first[0].context.clone()), (UseOp::Recall, "hay-kot/ktrlr", json!({"rank": 3})));
    let last = &first[1];
    let next = s.uses(&memory.id, 2, Some((last.created_at, &last.id))).unwrap();
    assert_eq!(sessions(&next), ["s-1"]);
    assert!(s.uses(&memory.id, 2, Some((next[0].created_at, &next[0].id))).unwrap().is_empty());
    assert!(matches!(s.uses("mem-none", 2, None), Err(MemoryError::NotFound(_))), "a memory that is not there says so");
}

#[test]
fn feedback_that_names_a_use_marks_it_and_a_use_of_another_memory_is_refused() {
    let mut s = store();
    let (memory, _) = s.add(new("Relay path"), None).unwrap();
    let (other, _) = s.add(new("Other"), None).unwrap();
    let window = std::time::Duration::ZERO;
    let ids = s.record_uses(&[used(&memory.id, UseOp::Recall, "s-1"), used(&other.id, UseOp::Recall, "s-1")], window, 200).unwrap();
    let (mine, theirs) = (ids[0].clone().unwrap(), ids[1].clone().unwrap());
    let score = s.get(&memory.id).unwrap().score;
    s.add_feedback(&memory.id, NewFeedback { use_id: mine.clone(), ..feedback("used") }).unwrap();
    assert_eq!(s.get(&memory.id).unwrap().score, score, "used is light: it leaves the score alone");
    assert_eq!(s.uses(&memory.id, 10, None).unwrap()[0].acted, ["used"]);
    assert_eq!(s.feedback(&memory.id).unwrap()[0].use_id, mine);
    for bad in [theirs.as_str(), "mu-none"] {
        assert!(matches!(s.add_feedback(&memory.id, NewFeedback { use_id: bad.into(), ..feedback("used") }), Err(MemoryError::Invalid(_))), "{bad}");
    }
    assert_eq!(s.feedback(&memory.id).unwrap().len(), 1, "a refused feedback adds nothing");
    assert!(s.uses(&other.id, 10, None).unwrap()[0].acted.is_empty());
}

#[test]
fn pruning_drops_old_rows_and_rows_past_the_cap_and_the_totals_stay() {
    let mut s = store();
    let (memory, _) = s.add(new("Relay path"), None).unwrap();
    let (other, _) = s.add(new("Other"), None).unwrap();
    let window = std::time::Duration::ZERO;
    for _ in 0..3 {
        s.record_uses(&[used(&memory.id, UseOp::Recall, "s-1")], window, 200).unwrap();
    }
    s.record_uses(&[used(&other.id, UseOp::Search, "s-1")], window, 200).unwrap();
    let before = s.usage(&memory.id).unwrap();

    let capped = s.record_uses(&[used(&memory.id, UseOp::Show, "s-2")], window, 2).unwrap();
    let rows = s.uses(&memory.id, 10, None).unwrap();
    assert_eq!(rows.len(), 2, "a write past the cap drops the oldest rows");
    assert_eq!(rows[0].id, capped[0].clone().unwrap(), "the newest stays");
    assert_eq!(s.usage(&memory.id).unwrap().recalled_count, before.recalled_count + 1, "the totals keep every use");

    let newest = rows[0].created_at.0;
    assert_eq!(s.prune_uses(Timestamp(newest), std::time::Duration::ZERO, 1).unwrap(), 2, "the older row of memory and the other memory's older-than-now row");
    assert_eq!(s.uses(&memory.id, 10, None).unwrap().len(), 1);
    assert!(s.uses(&other.id, 10, None).unwrap().is_empty(), "older than the retention");
    assert_eq!(s.usage(&other.id).unwrap().uses.search, 1, "its count stays");
    assert_eq!(s.prune_uses(Timestamp(newest), std::time::Duration::from_secs(3600), 200).unwrap(), 0, "nothing left to drop");
}

#[test]
fn the_store_opens_through_the_shared_path_with_foreign_keys_on() {
    let dir = std::env::temp_dir().join(format!("ktrlr-memories-pragma-{}-{}", std::process::id(), Timestamp::now().0));
    std::fs::create_dir_all(&dir).unwrap();
    let store = MemoryStore::open(&dir.join("memories.db")).unwrap();
    let on: bool = store.conn_for_test().pragma_query_value(None, "foreign_keys", |row| row.get(0)).unwrap();
    let mode: String = store.conn_for_test().pragma_query_value(None, "journal_mode", |row| row.get(0)).unwrap();
    assert_eq!((on, mode.as_str()), (true, "wal"));
    drop(store);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// The memories schema that releases v0.1.113 to v0.1.118 wrote, from 3328cda5: `project` and `repo` where `scope` is now.
const PRE_SCOPE_SCHEMA: &str = "
CREATE TABLE memories (
  id TEXT PRIMARY KEY, machine TEXT NOT NULL DEFAULT 'local',
  project TEXT NOT NULL DEFAULT '', repo TEXT NOT NULL DEFAULT '',
  title TEXT NOT NULL, body TEXT NOT NULL DEFAULT '', kind TEXT NOT NULL,
  status TEXT NOT NULL DEFAULT 'active',
  author_kind TEXT NOT NULL CHECK (author_kind IN ('human','agent')),
  author_agent TEXT NOT NULL DEFAULT '', author_session TEXT NOT NULL DEFAULT '', author_user TEXT NOT NULL DEFAULT '',
  props TEXT NOT NULL DEFAULT '{}',
  retired_at INTEGER NOT NULL DEFAULT 0, retired_by TEXT NOT NULL DEFAULT '', retired_reason TEXT NOT NULL DEFAULT '',
  created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL);
CREATE INDEX memories_repo ON memories(repo, status) WHERE repo != '';
CREATE INDEX memories_project ON memories(project, status) WHERE project != '';
CREATE TABLE memory_paths (
  memory_id TEXT NOT NULL REFERENCES memories(id) ON DELETE CASCADE, glob TEXT NOT NULL, position INTEGER NOT NULL,
  PRIMARY KEY (memory_id, glob));
CREATE TABLE memory_tags (
  memory_id TEXT NOT NULL REFERENCES memories(id) ON DELETE CASCADE, tag TEXT NOT NULL, position INTEGER NOT NULL,
  PRIMARY KEY (memory_id, tag));
CREATE INDEX memory_tags_tag ON memory_tags(tag COLLATE NOCASE);
CREATE TABLE memory_cites (
  memory_id TEXT NOT NULL REFERENCES memories(id) ON DELETE CASCADE, path TEXT NOT NULL, quote TEXT NOT NULL, position INTEGER NOT NULL);
CREATE INDEX memory_cites_memory ON memory_cites(memory_id);
CREATE TABLE memory_links (
  id TEXT PRIMARY KEY, memory_id TEXT NOT NULL REFERENCES memories(id) ON DELETE CASCADE,
  rel TEXT NOT NULL, kind TEXT NOT NULL, target TEXT NOT NULL, path TEXT NOT NULL DEFAULT '',
  by TEXT NOT NULL DEFAULT '', created_at INTEGER NOT NULL);
CREATE INDEX memory_links_memory ON memory_links(memory_id);
CREATE INDEX memory_links_target ON memory_links(target);
CREATE TABLE memory_feedback (
  id TEXT PRIMARY KEY, memory_id TEXT NOT NULL REFERENCES memories(id) ON DELETE CASCADE,
  verdict TEXT NOT NULL, note TEXT NOT NULL DEFAULT '', by_kind TEXT NOT NULL, by TEXT NOT NULL DEFAULT '', created_at INTEGER NOT NULL);
CREATE INDEX memory_feedback_memory ON memory_feedback(memory_id);
CREATE TABLE memory_revisions (
  memory_id TEXT NOT NULL REFERENCES memories(id) ON DELETE CASCADE, rev INTEGER NOT NULL,
  by TEXT NOT NULL DEFAULT '', before TEXT NOT NULL, created_at INTEGER NOT NULL,
  PRIMARY KEY (memory_id, rev));
CREATE VIRTUAL TABLE memory_fts USING fts5(id UNINDEXED, title, body);
";
const PRE_SCOPE_VISIBILITY: &str = "ALTER TABLE memories ADD COLUMN visibility TEXT NOT NULL DEFAULT 'shared' CHECK (visibility IN ('shared','private'));";

/// A pre-scope memories.db with three memories (one per scope source), a tag and a feedback row, then `later` run on
/// top at `version`.
fn pre_scope_db(name: &str, later: &[&str], version: u32) -> (std::path::PathBuf, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("ktrlr-memories-pre-scope-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("memories.db");
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(PRE_SCOPE_SCHEMA).unwrap();
    for sql in later {
        conn.execute_batch(sql).unwrap();
    }
    conn.execute_batch(
        "INSERT INTO memories (id, project, repo, title, body, kind, author_kind, author_user, created_at, updated_at)
           VALUES ('mem-repo', '', 'hay-kot/ktrlr', 'Relay path', 'Absolute.', 'hazard', 'human', 'hayden', 1, 1),
                  ('mem-project', 'remote', '', 'Project note', '', 'fact', 'agent', '', 2, 2),
                  ('mem-global', '', '', 'Everywhere', '', 'fact', 'human', '', 3, 3);
         INSERT INTO memory_fts (id, title, body) VALUES ('mem-repo', 'Relay path', 'Absolute.');
         INSERT INTO memory_tags (memory_id, tag, position) VALUES ('mem-repo', 'relay', 0);
         INSERT INTO memory_feedback (id, memory_id, verdict, by_kind, by, created_at) VALUES ('mf-old', 'mem-repo', 'accurate', 'human', 'hayden', 4);",
    )
    .unwrap();
    conn.pragma_update(None, "user_version", version).unwrap();
    (dir, path)
}

fn assert_pre_scope_db_upgraded(dir: &std::path::Path, path: &std::path::Path) {
    let mut store = MemoryStore::open(path).unwrap();
    let repo = store.get("mem-repo").unwrap();
    assert_eq!((repo.scope.as_str(), repo.tags.as_slice(), repo.visibility), ("repo/hay-kot/ktrlr", &["relay".to_owned()][..], Visibility::Shared));
    assert_eq!(store.get("mem-project").unwrap().scope, "project/remote");
    assert_eq!(store.get("mem-global").unwrap().scope, "global");
    assert_eq!(store.feedback("mem-repo").unwrap().len(), 1);
    let found = store.search("relay", &ListFilter::default()).unwrap();
    assert_eq!(found.iter().map(|(m, _)| m.id.as_str()).collect::<Vec<_>>(), ["mem-repo"]);

    assert!(store.approve("mem-repo", "hayden", ApproverKind::Person, true).unwrap().0.approved.is_some());
    let used = NewUse { memory_id: "mem-repo".into(), op: UseOp::Recall, session: String::new(), repo: String::new(), workspace: String::new(), context: json!({}) };
    store.record_uses(&[used], std::time::Duration::from_secs(60), 10).unwrap();
    assert_eq!(store.uses("mem-repo", 10, None).unwrap().len(), 1);
    drop(store);

    let backups: Vec<String> = std::fs::read_dir(dir.join("backups")).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    assert!(backups.iter().any(|b| b.ends_with("-pre-scope-memories.db")), "{backups:?}");
    MemoryStore::open(path).expect("a second open finds nothing to repair");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_pre_scope_database_from_v0_1_117_upgrades_with_its_memories() {
    let (dir, path) = pre_scope_db("v2", &[PRE_SCOPE_VISIBILITY], 2);
    assert_pre_scope_db_upgraded(&dir, &path);
}

#[test]
fn a_pre_scope_database_from_v0_1_113_upgrades_without_a_visibility_column() {
    let (dir, path) = pre_scope_db("v1", &[], 1);
    assert_pre_scope_db_upgraded(&dir, &path);
}

#[test]
fn a_pre_scope_database_that_later_builds_half_migrated_upgrades() {
    let (dir, path) = pre_scope_db("v3", &[PRE_SCOPE_VISIBILITY, crate::store::USES], 3);
    assert_pre_scope_db_upgraded(&dir, &path);
}

#[test]
fn a_pre_scope_database_that_later_builds_fully_migrated_upgrades() {
    let approval = "ALTER TABLE memories ADD COLUMN approved_at INTEGER NOT NULL DEFAULT 0; ALTER TABLE memories ADD COLUMN approved_by TEXT NOT NULL DEFAULT '';";
    let rest = "ALTER TABLE memories ADD COLUMN approved_kind TEXT NOT NULL DEFAULT '';
                ALTER TABLE memory_feedback ADD COLUMN use_id TEXT NOT NULL DEFAULT '';
                CREATE INDEX memory_feedback_use ON memory_feedback(use_id) WHERE use_id != '';";
    let (dir, path) = pre_scope_db("v5", &[approval, crate::store::USES, rest], 5);
    assert_pre_scope_db_upgraded(&dir, &path);
}
