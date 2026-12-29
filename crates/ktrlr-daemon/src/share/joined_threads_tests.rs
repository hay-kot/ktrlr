use ::share::wire::{DocumentKind, DocumentRef, GuestId, SharePart};
use ktrlr_ops::agent::share::ShareRole;

use super::super::guest::{Command, Finale};
use super::*;

type Commands = tokio::sync::mpsc::UnboundedReceiver<Command>;

fn sam() -> ThreadAuthor {
    ThreadAuthor { guest: Some(GuestId(2)), name: "Sam".into(), agent: false }
}

fn head_at(id: &str, revision: u64) -> ThreadHead {
    ThreadHead { id: id.into(), revision, quote: "the fields".into(), line: 3, outdated: false, by: sam(), resolved_by: None, sent: false, span: None }
}

fn said(id: &str, text: &str) -> ThreadComment {
    ThreadComment { id: id.into(), by: sam(), text: text.into(), at: 5, edited: false, deleted: false }
}

fn wire(id: &str, revision: u64) -> Thread {
    Thread { head: head_at(id, revision), comments: vec![said("c1", "Same order?")] }
}

fn welcome(joined: &mut Joined, can: Vec<Can>) {
    joined.apply(Event::Welcomed { host: "hayden".into(), agent: "claude".into(), ends_at: Some(9), you: 1, role: Some(ShareRole::Editor), can }, 3);
}

fn opened(can: Vec<Can>) -> (Joined, Commands) {
    let (commands, sent) = tokio::sync::mpsc::unbounded_channel();
    let mut joined = Joined::new("sj-1".into(), "Alex".into(), 1, None, commands, Finale::default());
    welcome(&mut joined, can);
    joined.apply(Event::About { session: None, parts: vec![SharePart::Agent, SharePart::Documents] }, 3);
    let list = vec![DocumentRef { id: "d-1".into(), title: "A".into(), folder: String::new(), name: "a.md".into(), kind: DocumentKind::Markdown }];
    joined.apply(Event::Documents { documents: list, left_out: 0 }, 4);
    joined.read_document("d-1").unwrap();
    joined.apply(Event::Document { id: "d-1".into(), text: "the fields".into(), why: None }, 5);
    (joined, sent)
}

fn with_threads(can: Vec<Can>) -> (Joined, Commands) {
    let (mut joined, mut sent) = opened(can);
    joined.apply(take_frame(&mut None, "d-1".into(), 7, 0, 1, vec![wire("k3f9", 7)]).unwrap(), 6);
    while sent.try_recv().is_ok() {}
    (joined, sent)
}

fn everything() -> Vec<Can> {
    vec![Can::Comment, Can::SendThreads]
}

fn texts(joined: &mut Joined) -> Vec<(String, bool)> {
    let on = joined.documents.opened_mut().next().unwrap();
    on.threads.threads.iter().flat_map(|held| held.thread.comments.iter().map(|c| (c.text.clone(), c.deleted))).collect()
}

fn asking(act: JoinedThreadAct) -> JoinedThreadIn {
    let some = |text: &str| Some(text.to_owned());
    JoinedThreadIn {
        joined: "sj-1".into(),
        act,
        document: some("d-1"),
        thread: some("k3f9"),
        comment: some("c1"),
        quote: some("the fields"),
        line: 3,
        text: some("Hi"),
        seen: None,
        file: None,
        diff_version: None,
        start: None,
        end: None,
    }
}

#[test]
fn a_list_is_whole_only_when_its_frames_come_in_order_and_within_the_limits() {
    let mut pending = None;
    let frame = |pending: &mut _, from, total, threads| take_frame(pending, "d-1".into(), 7, from, total, threads);
    assert!(frame(&mut pending, 0, 2, vec![wire("a", 1)]).is_none());
    assert!(matches!(frame(&mut pending, 1, 2, vec![wire("b", 7)]), Some(Event::Threads { threads, revision: 7, .. }) if threads.len() == 2));
    assert!(frame(&mut pending, 1, 2, vec![wire("b", 7)]).is_none(), "a frame with no list before it");
    frame(&mut pending, 0, 2, vec![wire("a", 1)]);
    assert!(take_frame(&mut pending, "d-2".into(), 7, 1, 2, vec![wire("b", 7)]).is_none() && pending.is_none(), "another document's frame ends the list");
    assert!(frame(&mut pending, 0, 1, vec![wire("a", 1), wire("b", 2)]).is_none(), "more than it said");
    assert!(frame(&mut pending, 0, 2, Vec::new()).is_none() && pending.is_none(), "a frame that brings nothing");
    assert!(frame(&mut pending, 0, MAX_THREADS + 1, vec![wire("a", 1)]).is_none() && pending.is_none());
    assert!(matches!(frame(&mut pending, 0, 0, Vec::new()), Some(Event::Threads { threads, .. }) if threads.is_empty()));
}

#[test]
fn a_hostile_hosts_threads_are_cleaned_or_left_out() {
    let odd = |change: fn(&mut Thread)| {
        let mut one = wire("a", 1);
        change(&mut one);
        thread(one).map(|held| Arc::unwrap_or_clone(held.thread))
    };
    assert!(odd(|t| t.head.id = "../x".into()).is_none());
    assert!(odd(|t| t.comments.clear()).is_none());
    assert!(odd(|t| t.comments[0].text = "x".repeat(::share::wire::MAX_THREAD_TEXT_BYTES + 1)).is_none());
    assert!(odd(|t| t.comments[0].text = "\u{200b}".into()).is_none(), "a comment that shows nothing");
    let named = odd(|t| (t.head.by.name, t.head.by.guest) = ("\u{202e}".into(), None)).unwrap();
    assert_eq!(named.head.by.name, "the host");
    assert_eq!(odd(|t| t.head.quote = "q".repeat(9000)).unwrap().head.quote.len(), MAX_QUOTE_CHARS);
    assert_eq!(odd(|t| t.comments = vec![said("c1", "one"), said("c1", "two")]).unwrap().comments.len(), 1);
    let many = odd(|t| t.comments = (0..500).map(|n| said(&format!("c{n}"), "hi")).collect()).unwrap();
    assert_eq!(many.comments.len(), MAX_THREAD_COMMENTS);
}

#[test]
fn changes_apply_in_order_and_only_to_a_document_that_is_open() {
    let (mut joined, _sent) = with_threads(everything());
    let change = |revision, comment: Option<ThreadComment>| changed_event("d-1".into(), head_at("k3f9", revision), comment).unwrap();
    assert_eq!(joined.apply(change(7, Some(said("c9", "old news"))), 7), Applied::Ignored, "the list has it already");
    assert_eq!(joined.apply(change(8, Some(said("c2", "Yes"))), 7), Applied::Threads("d-1".into()));
    joined.apply(change(9, Some(ThreadComment { edited: true, ..said("c2", "Yes, all") })), 7);
    let gone = |id| ThreadComment { deleted: true, ..said(id, "") };
    joined.apply(change(10, Some(gone("c1"))), 7);
    assert_eq!(texts(&mut joined), [(String::new(), true), ("Yes, all".to_owned(), false)]);
    joined.apply(change(11, Some(said("c3", "More"))), 7);
    joined.apply(change(12, Some(gone("c2"))), 7);
    assert_eq!(texts(&mut joined), [(String::new(), true), ("More".to_owned(), false)]);
    assert_eq!(joined.apply(changed_event("d-2".into(), head_at("k3f9", 20), Some(said("c1", "x"))).unwrap(), 8), Applied::Ignored);
    assert_eq!(joined.apply(Event::ThreadGone { document: "d-1".into(), thread: "k3f9".into() }, 9), Applied::Threads("d-1".into()));
    assert!(texts(&mut joined).is_empty());
    joined.apply(change(21, Some(said("c1", "again"))), 9);
    joined.apply(Event::Document { id: "d-1".into(), text: String::new(), why: Some(::share::wire::NoDocument::Gone) }, 10);
    assert!(texts(&mut joined).is_empty(), "the threads go with the document");
}

#[test]
fn a_host_cannot_make_this_guest_hold_more_than_the_limit() {
    let (mut joined, _sent) = opened(everything());
    let long = |id: &str, revision| Thread { head: head_at(id, revision), comments: (0..32).map(|n| said(&format!("c{n}"), &"x".repeat(8000))).collect() };
    assert!(take_frame(&mut None, "d-1".into(), 7, 0, 100, (0..100).map(|n| long(&format!("t{n}"), 7)).collect()).is_none(), "one list over the limit");
    let most = take_frame(&mut None, "d-1".into(), 7, 0, 60, (0..60).map(|n| long(&format!("t{n}"), 7)).collect()).unwrap();
    joined.apply(most, 6);
    for n in 0..200 {
        for c in 0..32 {
            let event = changed_event("d-1".into(), head_at(&format!("n{n}"), 100 + n * 32 + c), Some(said(&format!("c{c}"), &"x".repeat(8000)))).unwrap();
            joined.apply(event, 7);
        }
    }
    let held: usize = joined.documents.opened_mut().map(|opened| weight(&opened.threads.threads)).sum();
    assert!(held <= MAX_HELD && held > MAX_HELD / 2, "{held}");
}

#[test]
fn a_request_goes_out_only_when_the_host_listed_it_and_the_threads_came() {
    let refused = |can: Vec<Can>, act| with_threads(can).0.thread_frame(&asking(act), 9).unwrap_err().kind();
    assert_eq!(refused(Vec::new(), JoinedThreadAct::Reply), ErrorKind::Conflict, "an older host ends the link on it");
    assert_eq!(refused(vec![Can::Comment], JoinedThreadAct::Send), ErrorKind::Conflict);
    let (mut joined, _sent) = opened(everything());
    assert_eq!(joined.thread_frame(&asking(JoinedThreadAct::Start), 9).unwrap_err().kind(), ErrorKind::Conflict, "the list has not come");

    let (mut joined, _sent) = with_threads(everything());
    let frame = |joined: &mut Joined, act| joined.thread_frame(&asking(act), 9);
    assert!(matches!(frame(&mut joined, JoinedThreadAct::Start), Ok((_, GuestMsg::StartThread { line: 3, .. }))));
    assert!(matches!(frame(&mut joined, JoinedThreadAct::Reply), Ok((document, GuestMsg::Reply { .. })) if document == "d-1"));
    assert!(matches!(frame(&mut joined, JoinedThreadAct::Edit), Ok((_, GuestMsg::EditComment { .. }))));
    assert!(matches!(frame(&mut joined, JoinedThreadAct::Delete), Ok((_, GuestMsg::DeleteComment { .. }))));
    assert!(matches!(frame(&mut joined, JoinedThreadAct::Resolve), Ok((_, GuestMsg::ResolveThread { resolved: true, .. }))));
    assert!(matches!(frame(&mut joined, JoinedThreadAct::Reopen), Ok((_, GuestMsg::ResolveThread { resolved: false, .. }))));
    assert!(matches!(frame(&mut joined, JoinedThreadAct::Send), Ok((_, GuestMsg::SendThreads { seen: 7, .. }))));
    let other = JoinedThreadIn { thread: Some("zzzz".into()), ..asking(JoinedThreadAct::Reply) };
    assert_eq!(joined.thread_frame(&other, 9).unwrap_err().kind(), ErrorKind::NotFound);
    let long = JoinedThreadIn { text: Some("x".repeat(9000)), ..asking(JoinedThreadAct::Reply) };
    assert_eq!(joined.thread_frame(&long, 9).unwrap_err().kind(), ErrorKind::Invalid);
    let bad = JoinedThreadIn { comment: Some("a b".into()), ..asking(JoinedThreadAct::Delete) };
    assert_eq!(joined.thread_frame(&bad, 9).unwrap_err().kind(), ErrorKind::Invalid, "the host ends the link on such an id");
    for _ in 7..REQUESTS_IN_WINDOW {
        frame(&mut joined, JoinedThreadAct::Reply).unwrap();
    }
    assert!(frame(&mut joined, JoinedThreadAct::Reply).is_err(), "too fast");

    welcome(&mut joined, everything());
    assert!(joined.thread_frame(&asking(JoinedThreadAct::Reply), 99_000).is_err(), "after a redial the host's list comes first");
}

#[test]
fn an_answer_reaches_its_asker_and_a_lost_link_leaves_none_waiting() {
    let (mut joined, _sent) = with_threads(everything());
    let ask = |joined: &mut Joined, req: &str| {
        let (asker, answer) = sync_channel(1);
        joined.requests.waiting.insert(req.into(), asker);
        answer
    };
    let answer = ask(&mut joined, "r1");
    joined.apply(Event::ThreadAnswer { req: "r1".into(), waiting: false, why: Some(ThreadRefused::Gone) }, 9);
    assert_eq!(answer.try_recv(), Ok(Err(ThreadRefused::Gone)));
    let answers = [ask(&mut joined, "r2"), ask(&mut joined, "r3")];
    joined.apply(Event::ThreadUnsent("r2".into()), 9);
    joined.apply(Event::Offline { error: "lost".into() }, 9);
    for answer in answers {
        assert_eq!(answer.try_recv(), Err(std::sync::mpsc::TryRecvError::Disconnected));
    }
}

#[test]
fn a_send_shows_until_the_agent_has_it_and_a_refusal_stays() {
    let (mut joined, _sent) = with_threads(everything());
    let shown = |joined: &Joined| joined.requests.sends.iter().filter(|send| !send.unsure).map(|send| (send.state, send.why)).collect::<Vec<_>>();
    let answer = |req: &str, waiting, why| Event::ThreadAnswer { req: req.into(), waiting, why };
    joined.keep_send("r1".into(), SendOn::Document("d-1".into()));
    assert!(joined.thread_frame(&asking(JoinedThreadAct::Send), 9).is_err(), "one send of a document at a time");
    assert_eq!(joined.apply(answer("r1", true, None), 9), Applied::Threads("d-1".into()));
    assert_eq!(shown(&joined), [(JoinedSendState::Waiting, None)]);
    joined.apply(answer("r1", false, Some(ThreadRefused::TurnedDown)), 9);
    assert_eq!(shown(&joined), [(JoinedSendState::Refused, Some(ThreadRefused::TurnedDown))]);
    assert!(joined.thread_frame(&asking(JoinedThreadAct::Send), 9).is_ok());
    joined.keep_send("r2".into(), SendOn::Document("d-1".into()));
    joined.apply(answer("r2", false, None), 9);
    assert_eq!(shown(&joined), []);
    joined.keep_send("r3".into(), SendOn::Document("d-1".into()));
    welcome(&mut joined, everything());
    assert_eq!(shown(&joined), [], "the host tells again of the ones that wait");
    joined.apply(answer("r3", true, None), 9);
    assert_eq!(shown(&joined), [(JoinedSendState::Waiting, None)]);
    joined.apply(answer("r3", false, Some(ThreadRefused::TurnedDown)), 9);
    assert_eq!(shown(&joined), [(JoinedSendState::Refused, Some(ThreadRefused::TurnedDown))]);
}
