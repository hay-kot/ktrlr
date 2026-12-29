use ::share::wire::{Can, DiffPoint, DiffRow, DiffSide, DiffSpan, GuestId, MAX_DIFF_SPAN_ROWS, Thread, ThreadAuthor, ThreadComment, ThreadHead};
use ktrlr_ops::agent::share::ShareRole;
use ktrlr_ops::agent::share_threads::{JoinedThreadAct, JoinedThreadIn, JoinedThreadsIn, ThreadPoint, ThreadSide};

use super::super::guest::{Command, Finale};
use super::super::joined_documents::Asks;
use super::super::joined_threads;
use super::*;

type Commands = tokio::sync::mpsc::UnboundedReceiver<Command>;

const VERSION: &str = "ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12";

fn file(id: &str, path: &str) -> DiffFileRef {
    DiffFileRef { id: id.into(), path: path.into(), old_path: None, status: DiffStatus::Modified, additions: 1, deletions: 1, binary: false }
}

fn files(range: std::ops::Range<usize>) -> Vec<DiffFileRef> {
    range.map(|n| file(&format!("f-{n}"), &format!("src/{n}.rs"))).collect()
}

fn hunks() -> Vec<DiffHunk> {
    let row = |kind, old, new, text: &str| DiffRow { kind, old, new, text: text.into() };
    vec![DiffHunk {
        header: "@@ -1,2 +1,2 @@".into(),
        rows: vec![row(DiffRowKind::Context, 1, 1, "fn form() {"), row(DiffRowKind::Deletion, 2, 0, "    street();"), row(DiffRowKind::Addition, 0, 2, "    street_and_number();")],
    }]
}

/// A joined share the host let in, with a diff of `list`, and what it sends to the host.
fn sharing(list: Vec<DiffFileRef>) -> (Joined, Commands) {
    let (commands, sent) = tokio::sync::mpsc::unbounded_channel();
    let mut joined = Joined::new("sj-1".into(), "Alex".into(), 1, None, commands, Finale::default());
    welcome(&mut joined);
    joined.apply(Event::About { session: None, parts: vec![SharePart::Agent, SharePart::Diff] }, 3);
    assert_eq!(joined.apply(Event::DiffFiles { files: list, left_out: 0 }, 4), Applied::Diff);
    (joined, sent)
}

fn welcome(joined: &mut Joined) {
    joined.apply(Event::Welcomed { host: "hayden".into(), agent: "claude".into(), ends_at: Some(9), you: 1, role: Some(ShareRole::Editor), can: vec![Can::Comment, Can::SendThreads] }, 3);
}

fn sent(commands: &mut Commands) -> Vec<GuestMsg> {
    std::iter::from_fn(|| commands.try_recv().ok()).filter_map(|command| if let Command::Send(msg) = command { Some(msg) } else { None }).collect()
}

fn ids(ids: &[&str]) -> Vec<String> {
    ids.iter().map(|id| (*id).to_owned()).collect()
}

fn came(joined: &mut Joined, id: &str, revision: u64) -> Applied {
    joined.apply(file_event(id.into(), revision, VERSION.into(), DiffFileState::Text, hunks()).unwrap(), 5)
}

fn span(start: u32, end: u32) -> DiffSpan {
    DiffSpan { start: DiffPoint { side: DiffSide::New, line: start }, end: DiffPoint { side: DiffSide::New, line: end } }
}

fn thread(id: &str, revision: u64, quote: &str, at: Option<DiffSpan>) -> Thread {
    let sam = ThreadAuthor { guest: Some(GuestId(2)), name: "Sam".into(), agent: false };
    let head = ThreadHead { id: id.into(), revision, quote: quote.into(), line: 2, outdated: false, by: sam.clone(), resolved_by: None, sent: false, span: at };
    Thread { head, comments: vec![ThreadComment { id: "c1".into(), by: sam, text: "Two fields?".into(), at: 5, edited: false, deleted: false }] }
}

#[test]
fn a_list_is_whole_only_when_its_frames_come_in_order_and_within_the_limit() {
    let mut pending = None;
    assert!(take_frame(&mut pending, 4, 0, 3, files(0..2), 0).is_none());
    let Some(Event::DiffFiles { files: whole, left_out: 7 }) = take_frame(&mut pending, 4, 2, 3, files(2..3), 7) else { panic!("the last frame completes the list") };
    assert_eq!(whole, files(0..3));
    take_frame(&mut pending, 4, 0, 3, files(0..1), 0);
    assert!(take_frame(&mut pending, 5, 1, 3, files(1..3), 0).is_none() && pending.is_none(), "a frame of another revision ends the list");
    assert!(take_frame(&mut pending, 4, 0, 1, files(0..2), 0).is_none(), "more than it said");
    assert!(take_frame(&mut pending, 4, 0, MAX_DIFF_FILES + 1, files(0..1), 0).is_none());
    let odd = vec![file("f-1", "../../etc/passwd"), file("f-2", "ok.rs"), file("f-2", "again.rs"), file("f/3", "x.rs")];
    assert!(matches!(take_frame(&mut pending, 4, 0, 4, odd, 0), Some(Event::DiffFiles { files, .. }) if files == [file("f-2", "ok.rs")]), "bad paths, bad ids and an id twice are left out");
}

#[test]
fn a_file_frame_must_be_one_a_diff_can_have() {
    assert!(file_event("f-1".into(), 1, VERSION.into(), DiffFileState::Text, hunks()).is_some());
    assert!(file_event("f-1".into(), 1, String::new(), DiffFileState::Binary, Vec::new()).is_some());
    assert!(file_event("f-1".into(), 1, "x".into(), DiffFileState::Text, hunks()).is_none(), "a version that is not one");
    assert!(file_event("f-1".into(), 1, VERSION.into(), DiffFileState::Binary, Vec::new()).is_none(), "a version on a file with no text");
    assert!(file_event("f-1".into(), 1, String::new(), DiffFileState::Gone, hunks()).is_none(), "rows on a file with no text");
    assert!(file_event("../f".into(), 1, VERSION.into(), DiffFileState::Text, hunks()).is_none());
    let mut wrong = hunks();
    wrong[0].rows[2].old = 9;
    assert!(file_event("f-1".into(), 1, VERSION.into(), DiffFileState::Text, wrong).is_none(), "an addition with an old line");
}

#[test]
fn a_file_nobody_here_asked_for_is_dropped_and_an_older_read_does_not_replace_a_newer() {
    let (mut joined, mut commands) = sharing(files(0..2));
    assert_eq!(came(&mut joined, "f-0", 4), Applied::Ignored);
    let first = joined.read_diff_files(&ids(&["f-0", "f-9"])).unwrap();
    assert_eq!(first.iter().map(|read| read.state).collect::<Vec<_>>(), [JoinedDiffState::Loading, JoinedDiffState::Gone], "an id the list does not have");
    assert_eq!(sent(&mut commands), [GuestMsg::OpenDiffFiles { ids: ids(&["f-0"]) }]);
    assert_eq!(came(&mut joined, "f-0", 4), Applied::Diff);
    assert_eq!(joined.apply(file_event("f-0".into(), 3, String::new(), DiffFileState::Gone, Vec::new()).unwrap(), 6), Applied::Ignored, "a read of an older list came late");
    let read = joined.read_diff_files(&ids(&["f-0"])).unwrap().remove(0);
    assert_eq!((read.state, read.version.as_str(), read.hunks[0].rows.len(), read.revision), (JoinedDiffState::Text, VERSION, 3, 1));
    assert!(sent(&mut commands).is_empty(), "a held file is not asked for again");
}

#[test]
fn the_seventeenth_file_closes_the_one_read_longest_ago_and_a_call_asks_for_at_most_sixteen() {
    let (mut joined, mut commands) = sharing(files(0..40));
    let first: Vec<String> = (0..16).map(|n| format!("f-{n}")).collect();
    joined.read_diff_files(&first).unwrap();
    joined.read_diff_files(&ids(&["f-0"])).unwrap();
    sent(&mut commands);
    joined.read_diff_files(&ids(&["f-16"])).unwrap();
    assert_eq!(sent(&mut commands), [GuestMsg::CloseDiffFiles { ids: ids(&["f-1"]) }, GuestMsg::OpenDiffFiles { ids: ids(&["f-16"]) }]);
    let many: Vec<String> = (20..37).map(|n| format!("f-{n}")).collect();
    assert!(joined.read_diff_files(&many).is_err());
}

#[test]
fn a_file_that_leaves_the_list_goes_with_its_rows_and_threads_and_no_diff_drops_everything() {
    let (mut joined, _commands) = sharing(files(0..2));
    joined.read_diff_files(&ids(&["f-0", "f-1"])).unwrap();
    came(&mut joined, "f-0", 4);
    joined.apply(joined_threads::take_frame(&mut None, "f-0".into(), 3, 0, 1, vec![thread("k3f9", 3, "x", Some(span(2, 2)))]).unwrap(), 5);
    assert_eq!(joined.diff.threads.len(), 1);
    joined.apply(Event::DiffFiles { files: files(1..2), left_out: 0 }, 6);
    assert!(joined.diff.threads.is_empty());
    assert_eq!(joined.read_diff_files(&ids(&["f-0"])).unwrap()[0].state, JoinedDiffState::Gone);
    joined.apply(Event::About { session: None, parts: vec![SharePart::Agent] }, 7);
    assert!(!joined.diff.listed && joined.diff.opened.is_empty());
    assert!(joined.read_diff_files(&ids(&["f-1"])).is_err(), "the host shares no diff");
}

#[test]
fn after_a_new_link_the_first_list_asks_again_for_the_open_files() {
    let (mut joined, mut commands) = sharing(files(0..3));
    joined.read_diff_files(&ids(&["f-0", "f-2"])).unwrap();
    sent(&mut commands);
    welcome(&mut joined);
    assert!(!joined.diff.reads, "the host forgot that this guest reads the diff");
    joined.apply(Event::DiffFiles { files: files(1..3), left_out: 0 }, 6);
    assert_eq!(sent(&mut commands), [GuestMsg::OpenDiffFiles { ids: ids(&["f-2"]) }]);
    joined.apply(Event::DiffFiles { files: files(0..3), left_out: 0 }, 7);
    assert!(sent(&mut commands).is_empty(), "once");
}

#[test]
fn threads_on_the_diff_count_only_once_this_guest_reads_it_and_only_on_listed_files() {
    let (mut joined, _commands) = sharing(files(0..2));
    let listed = |joined: &mut Joined, id: &str| joined.apply(joined_threads::take_frame(&mut None, id.into(), 3, 0, 1, vec![thread("k3f9", 3, "x", Some(span(2, 2)))]).unwrap(), 5);
    assert_eq!(listed(&mut joined, "f-1"), Applied::Ignored, "no file asked for yet: an older guest never gets these");
    joined.read_diff_files(&ids(&["f-0"])).unwrap();
    assert_eq!(listed(&mut joined, "f-1"), Applied::DiffThreads, "every file of the list, not only the open one");
    assert_eq!(listed(&mut joined, "f-9"), Applied::Ignored);
    let new = joined_threads::changed_event("f-0".into(), thread("a1b2", 4, "y", Some(span(1, 2))).head, Some(thread("a1b2", 4, "", None).comments.remove(0))).unwrap();
    assert_eq!(joined.apply(new, 6), Applied::DiffThreads, "the first thread of a file comes as a change alone");
    let bad = ThreadHead { span: Some(DiffSpan { start: DiffPoint { side: DiffSide::Other, line: 1 }, end: DiffPoint { side: DiffSide::New, line: 0 } }), ..thread("c3d4", 5, "z", None).head };
    assert!(joined_threads::changed_event("f-0".into(), bad, None).is_none(), "a span no diff has");
}

#[test]
fn a_quote_of_rows_keeps_its_line_breaks_up_to_the_most_rows_of_a_thread() {
    let (mut joined, _commands) = sharing(files(0..1));
    joined.read_diff_files(&ids(&["f-0"])).unwrap();
    let rows: Vec<String> = (0..250).map(|n| format!("row {n}\u{202e}")).collect();
    joined.apply(joined_threads::take_frame(&mut None, "f-0".into(), 3, 0, 1, vec![thread("k3f9", 3, &rows.join("\n"), Some(span(1, 250)))]).unwrap(), 5);
    let quote = joined.diff.threads["f-0"].threads_for_test()[0].head.quote.clone();
    assert!(quote.starts_with("row 0\nrow 1\n") && !quote.contains('\u{202e}'), "{quote:.40}");
    assert!(quote.lines().count() <= MAX_DIFF_SPAN_ROWS && quote.chars().count() <= ::share::wire::MAX_QUOTE_CHARS);
}

#[test]
fn a_thread_on_the_diff_names_a_listed_file_a_version_and_a_row() {
    let (mut joined, mut commands) = sharing(files(0..1));
    let point = |line| Some(ThreadPoint { side: ThreadSide::New, line });
    let ask = |file: &str, version: &str| JoinedThreadIn {
        joined: "sj-1".into(),
        act: JoinedThreadAct::StartDiff,
        document: None,
        thread: None,
        comment: None,
        quote: None,
        line: 0,
        text: Some("Two fields?".into()),
        seen: None,
        file: Some(file.into()),
        diff_version: Some(version.into()),
        start: point(2),
        end: None,
    };
    assert!(joined.thread_frame_for_test(&ask("f-9", VERSION)).is_err(), "a file the list does not have");
    assert!(joined.thread_frame_for_test(&ask("f-0", "x")).is_err());
    let (file, msg) = joined.thread_frame_for_test(&ask("f-0", VERSION)).unwrap();
    assert_eq!(file, "f-0");
    let GuestMsg::StartDiffThread { start, end, .. } = msg else { panic!("{msg:?}") };
    assert_eq!((start, end), (span(2, 2).start, span(2, 2).end), "one row when there is no end");
    let send = JoinedThreadIn { act: JoinedThreadAct::SendDiff, file: None, diff_version: None, start: None, ..ask("f-0", VERSION) };
    assert!(matches!(joined.thread_frame_for_test(&send), Ok((_, GuestMsg::SendDiffThreads { .. }))));
    let _ = JoinedThreadsIn { joined: "sj-1".into(), document: String::new(), diff: true };
    sent(&mut commands);
}

#[tokio::test(start_paused = true)]
async fn asks_for_files_of_the_diff_go_together_and_a_close_goes_first() {
    let mut asks = Asks::new();
    assert!(asks.take(GuestMsg::OpenDiffFiles { ids: ids(&["f-1", "f-2"]) }).is_none());
    assert!(asks.take(GuestMsg::OpenDiffFiles { ids: ids(&["f-2", "f-3"]) }).is_none());
    assert!(asks.take(GuestMsg::CloseDiffFiles { ids: ids(&["f-3", "f-9"]) }).is_none(), "f-9 was never asked for, and f-3 never went");
    assert_eq!(asks.next().await, GuestMsg::OpenDiffFiles { ids: ids(&["f-1", "f-2"]) });
    asks.take(GuestMsg::CloseDiffFiles { ids: ids(&["f-1"]) });
    asks.take(GuestMsg::OpenDiffFiles { ids: ids(&["f-4"]) });
    assert_eq!(asks.next().await, GuestMsg::CloseDiffFiles { ids: ids(&["f-1"]) });
    assert_eq!(asks.next().await, GuestMsg::OpenDiffFiles { ids: ids(&["f-4"]) });
}
