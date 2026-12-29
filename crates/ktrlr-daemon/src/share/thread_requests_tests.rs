use std::collections::BTreeMap;

use ::share::wire::HostMsg;
use ktrlr_drive::Root;

use super::super::documents::SharedDocuments;
use super::super::gateway::{Out, Outbox, Queue, Report};
use super::super::tests::{by, hosted_of, lost_guest};
use super::super::threads::frames;
use super::super::{Guest, RoleWork};
use super::*;
use crate::share::thread_text;

const PATH: &str = "plans/address-form.md";
const EDITOR: u8 = 1;
const PARTICIPANT: u8 = 2;
const VIEWER: u8 = 3;
/// A Participant let in after the first thread, in a share that hides its history.
const LATE: u8 = 4;

fn doc() -> Board {
    Board::Document(PATH.into())
}

fn send_doc() -> SendBoard {
    SendBoard::Document(PATH.into())
}

struct Rig {
    shares: Shares,
    queues: BTreeMap<u8, Queue>,
    work: mpsc::Receiver<ThreadWork>,
    root: Root,
    dir: tempfile::TempDir,
    asked: usize,
}

impl Rig {
    /// Everyone has the document open, and thread "aaaa" by the Participant is on it.
    fn new() -> Rig {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("acme/shop");
        std::fs::create_dir_all(folder.join("plans")).unwrap();
        std::fs::write(folder.join(PATH), "# Address form\n\nStreet and number are one field.\n\nThe postcode is checked.\n").unwrap();
        std::fs::write(folder.join("page.html"), "<p>one field</p>").unwrap();
        let root = Root::new(dir.path().canonicalize().unwrap());
        let documents = Arc::new(SharedDocuments::new("acme/shop".into(), true));
        let endpoint = ::share::ShareRuntime::start().unwrap();
        let endpoint = endpoint.block_on(async { ::share::ShareEndpoint::bind(&::share::EndpointConfig::new(None).loopback()).await.unwrap().id() });
        let mut queues = BTreeMap::new();
        let guests = [(EDITOR, ShareRole::Editor), (PARTICIPANT, ShareRole::Participant), (VIEWER, ShareRole::Viewer), (LATE, ShareRole::Participant)].map(|(id, role)| {
            let (out, queue) = Outbox::new(256);
            queues.insert(id, queue);
            Guest { name: format!("Guest {id}"), state: ShareGuestState::Allowed, lost: None, out: Some(out), role, ..lost_guest(id, endpoint, ShareGuestState::Allowed, 0) }
        });
        let mut hosted = hosted_of("sh-1", "s-1", guests.into());
        hosted.documents = Some(documents);
        let mut shares = Shares::new(None);
        shares.hosted.insert("sh-1".into(), hosted);
        let (tx, work) = mpsc::channel();
        shares.threads_tx = Some(tx);
        let mut rig = Rig { shares, queues, work, root, dir, asked: 0 };
        rig.scan();
        let document = rig.document(PATH);
        let who = Who { by: Author::Guest { id: PARTICIPANT, name: "Guest 2".into() }, sees_from: 0 };
        rig.hosted().threads.held().start(&who, "aaaa".into(), &doc(), Place { quote: "one field".into(), line: 3, span: None, kinds: Vec::new() }, "Split this?", 1_000).unwrap();
        for guest in &mut rig.hosted().guests {
            guest.open_documents.push(document.clone());
        }
        let started = rig.hosted().threads.held().started();
        rig.guest(LATE).threads_from = started;
        rig
    }

    fn hosted(&mut self) -> &mut Hosted {
        self.shares.hosted.get_mut("sh-1").unwrap()
    }

    fn guest(&mut self, id: u8) -> &mut Guest {
        self.hosted().guests.iter_mut().find(|g| g.id == id).unwrap()
    }

    fn documents(&mut self) -> Arc<SharedDocuments> {
        self.hosted().documents.clone().unwrap()
    }

    fn scan(&mut self) {
        let found = self.root.documents_inside("acme/shop").unwrap();
        self.documents().scanned(&Root::new(self.root.path()), found);
    }

    fn document(&mut self, path: &str) -> String {
        self.documents().id_of(path).unwrap()
    }

    fn heard(&mut self, guest: u8) -> Vec<HostMsg> {
        let mut heard = Vec::new();
        while let Ok(out) = self.queues.get_mut(&guest).unwrap().frames.try_recv() {
            if let Out::Msg(msg) = out {
                heard.push(msg);
            }
        }
        heard
    }

    fn apply(&mut self, guest: u8, msg: GuestMsg) {
        msg.validate().expect("the link takes this frame");
        self.shares.apply(Report::Thread { share: "sh-1".into(), guest, msg });
    }

    /// The passages that were asked for are looked for and the threads kept, as the worker does.
    fn work(&mut self) {
        while let Ok(work) = self.work.try_recv() {
            match work {
                ThreadWork::Start(starting) => {
                    let found = self.documents().markdown(&starting.document).and_then(|text| place(&text, &starting.quote, starting.line));
                    let id = self.shares.free_thread_id();
                    self.hosted().start_found(2_000, *starting, id, found);
                }
                ThreadWork::StartDiff(starting) => {
                    let diff = self.hosted().diff.clone().unwrap();
                    let found = diff_place(&diff, &starting, &read_files);
                    let id = self.shares.free_thread_id();
                    self.hosted().start_diff_found(2_000, *starting, id, found);
                }
                ThreadWork::Look { .. } | ThreadWork::LookDiff { .. } => {}
            }
        }
    }

    /// What `guest` is answered: `Ok(true)` for a send that waits, None for no answer.
    fn asks(&mut self, guest: u8, msg: GuestMsg) -> Option<Result<bool, ThreadRefused>> {
        self.heard(guest);
        // Each ask stands for one after a pause: the rate has a test of its own.
        self.hosted().thread_rates.clear();
        self.apply(guest, msg);
        self.work();
        self.answer(guest)
    }

    fn answer(&mut self, guest: u8) -> Option<Result<bool, ThreadRefused>> {
        self.heard(guest).into_iter().rev().find_map(|msg| match msg {
            HostMsg::ThreadAnswer { waiting, why, .. } => Some(why.map_or(Ok(waiting), Err)),
            _ => None,
        })
    }

    fn req(&mut self) -> String {
        self.asked += 1;
        format!("r{}", self.asked)
    }

    fn start(&mut self) -> GuestMsg {
        let document = self.document(PATH);
        GuestMsg::StartThread { req: self.req(), document, quote: "postcode is checked".into(), line: 5, text: "How?".into() }
    }

    fn send(&mut self) -> GuestMsg {
        let document = self.document(PATH);
        GuestMsg::SendThreads { req: self.req(), document, seen: u64::MAX }
    }

    fn requests_on(&mut self, thread: &str) -> Vec<GuestMsg> {
        let (req, thread, comment, text) = (self.req(), thread.to_owned(), "c1".to_owned(), "Words".to_owned());
        vec![
            GuestMsg::Reply { req: req.clone(), thread: thread.clone(), text: text.clone() },
            GuestMsg::EditComment { req: req.clone(), thread: thread.clone(), comment: comment.clone(), text },
            GuestMsg::ResolveThread { req: req.clone(), thread: thread.clone(), resolved: true },
            GuestMsg::DeleteComment { req, thread, comment },
        ]
    }

    fn threads(&mut self) -> usize {
        self.hosted().threads.held().list(&doc(), 0).0.len()
    }

    fn proposal(&mut self) -> ShareProposal {
        self.hosted().proposals.last().expect("a proposal").view.clone()
    }

    /// The Editor's send as the role worker approves it, waiting in the agent's queue: its ticket.
    fn send_by_role(&mut self) -> String {
        self.hosted().brake = Ok(());
        let send = self.send();
        assert_eq!(self.asks(EDITOR, send), None, "it is on its way, so nothing says that it waits");
        let id = self.proposal().id;
        assert_eq!(self.shares.role_work, [RoleWork::Approve { share: "sh-1".into(), proposal: id.clone() }]);
        let hosted = self.hosted();
        hosted.decide_checked("sh-1", &id, None, 3_000, ProposalState::Approved, by("Editor")).unwrap();
        hosted.new_ticket(&id).unwrap()
    }
}

#[test]
fn each_role_may_do_what_the_access_table_says() {
    let not_allowed = Some(Err(ThreadRefused::NotAllowed));
    let done = Some(Ok(false));
    for (guest, starts, replies, edits, resolves, deletes, sends) in [
        (EDITOR, done, done, not_allowed, not_allowed, not_allowed, Some(Ok(true))),
        (PARTICIPANT, done, done, done, done, done, not_allowed),
        (VIEWER, not_allowed, not_allowed, not_allowed, not_allowed, not_allowed, not_allowed),
    ] {
        let mut rig = Rig::new();
        let start = rig.start();
        assert_eq!(rig.asks(guest, start), starts, "guest {guest} starts");
        let requests = rig.requests_on("aaaa");
        let send = rig.send();
        assert_eq!(rig.asks(guest, send), sends, "guest {guest} sends");
        for (request, expected) in requests.into_iter().zip([replies, edits, resolves, deletes]) {
            assert_eq!(rig.asks(guest, request.clone()), expected, "guest {guest}: {request:?}");
        }
    }
}

#[test]
fn a_guest_that_is_not_let_in_is_not_even_answered() {
    for state in [ShareGuestState::Requesting, ShareGuestState::Lost, ShareGuestState::Left, ShareGuestState::Removed] {
        let mut rig = Rig::new();
        rig.guest(PARTICIPANT).state = state;
        let start = rig.start();
        let requests = rig.requests_on("aaaa");
        for request in requests.into_iter().chain([start]) {
            assert_eq!(rig.asks(PARTICIPANT, request), None, "{state:?}");
        }
        assert_eq!(rig.threads(), 1, "{state:?}");
    }
}

#[test]
fn a_late_guest_gets_gone_for_a_thread_from_before_it_and_hears_nothing_of_it() {
    let mut rig = Rig::new();
    let mut requests = rig.requests_on("aaaa");
    requests.extend(rig.requests_on("none"));
    for request in requests {
        assert_eq!(rig.asks(LATE, request.clone()), Some(Err(ThreadRefused::Gone)), "{request:?}");
    }
    rig.guest(LATE).role = ShareRole::Editor;
    let send = rig.send();
    assert_eq!(rig.asks(LATE, send), Some(Err(ThreadRefused::NothingNew)));
    let send = rig.send();
    assert_eq!(rig.asks(EDITOR, send), Some(Ok(true)));
    let send = rig.send();
    assert_eq!(rig.asks(LATE, send), Some(Err(ThreadRefused::NothingNew)), "not that a hidden thread is on its way");
    let reply = rig.requests_on("aaaa").remove(0);
    rig.heard(LATE);
    assert_eq!(rig.asks(EDITOR, reply), Some(Ok(false)));
    assert!(rig.heard(LATE).is_empty(), "no thread, no proposal");
    assert!(rig.heard(VIEWER).iter().any(|msg| matches!(msg, HostMsg::ThreadChanged { .. })), "a viewer reads along");
}

#[test]
fn a_thread_starts_only_on_a_document_the_guest_has_open_and_only_on_words_that_are_in_it() {
    let gone = Some(Err(ThreadRefused::Gone));
    let mut rig = Rig::new();
    let start = rig.start();
    rig.guest(PARTICIPANT).open_documents.clear();
    assert_eq!(rig.asks(PARTICIPANT, start.clone()), gone, "not open");
    let GuestMsg::StartThread { document, .. } = start.clone() else { unreachable!() };
    rig.guest(PARTICIPANT).open_documents.push(document);

    let with = |change: &dyn Fn(&mut String, &mut String, &mut String)| {
        let GuestMsg::StartThread { req, mut document, mut quote, line, mut text } = start.clone() else { unreachable!() };
        change(&mut document, &mut quote, &mut text);
        GuestMsg::StartThread { req, document, quote, line, text }
    };
    assert_eq!(rig.asks(PARTICIPANT, with(&|_, quote, _| *quote = "not in the document".into())), Some(Err(ThreadRefused::DocumentChanged)));
    assert_eq!(rig.asks(PARTICIPANT, with(&|_, _, text| *text = "x".repeat(::share::wire::MAX_THREAD_TEXT_BYTES + 1))), Some(Err(ThreadRefused::TooLong)));
    let page = rig.document("page.html");
    rig.guest(PARTICIPANT).open_documents.push(page.clone());
    assert_eq!(rig.asks(PARTICIPANT, with(&|document, quote, _| (*document, *quote) = (page.clone(), "one field".into()))), Some(Err(ThreadRefused::Other)), "a page has no comments");

    rig.documents().switch(false);
    assert_eq!(rig.asks(PARTICIPANT, start.clone()), gone, "the documents are off");
    assert_eq!(rig.threads(), 1);
}

#[test]
fn a_start_is_checked_again_after_the_file_was_read() {
    let changes: [(&str, fn(&mut Rig), Option<Result<bool, ThreadRefused>>); 5] = [
        ("lowered", |rig| rig.guest(PARTICIPANT).role = ShareRole::Viewer, Some(Err(ThreadRefused::NotAllowed))),
        ("closed", |rig| rig.guest(PARTICIPANT).open_documents.clear(), Some(Err(ThreadRefused::Gone))),
        ("off", |rig| assert!(rig.hosted().switch_documents(false)), Some(Err(ThreadRefused::Gone))),
        (
            "deleted",
            |rig| {
                std::fs::remove_file(rig.dir.path().join("acme/shop").join(PATH)).unwrap();
                rig.scan();
            },
            Some(Err(ThreadRefused::Gone)),
        ),
        ("removed", |rig| rig.guest(PARTICIPANT).state = ShareGuestState::Removed, None),
    ];
    for (name, change, answer) in changes {
        let mut rig = Rig::new();
        let start = rig.start();
        rig.apply(PARTICIPANT, start);
        change(&mut rig);
        rig.heard(PARTICIPANT);
        rig.work();
        assert_eq!(rig.answer(PARTICIPANT), answer, "{name}");
        assert_eq!(rig.threads(), 1, "{name}");
    }
}

#[test]
fn threads_are_gone_for_every_guest_while_the_documents_are_off() {
    let mut rig = Rig::new();
    let send = rig.send();
    rig.hosted().switch_documents(false);
    let requests = rig.requests_on("aaaa");
    for request in requests.into_iter().chain([]) {
        assert_eq!(rig.asks(PARTICIPANT, request), Some(Err(ThreadRefused::Gone)));
    }
    assert_eq!(rig.asks(EDITOR, send), Some(Err(ThreadRefused::Gone)));
}

#[test]
fn a_guest_that_asks_too_fast_is_told_and_nothing_is_written() {
    let mut rig = Rig::new();
    let reply = rig.requests_on("aaaa").remove(0);
    (0..REQUESTS_IN_WINDOW).for_each(|_| rig.apply(PARTICIPANT, reply.clone()));
    rig.heard(PARTICIPANT);
    rig.apply(PARTICIPANT, reply.clone());
    assert_eq!(rig.answer(PARTICIPANT), Some(Err(ThreadRefused::TooFast)));
    rig.apply(EDITOR, reply);
    assert_eq!(rig.answer(EDITOR), Some(Ok(false)), "one guest does not slow another");
}

#[test]
fn an_editors_send_is_a_card_whose_text_goes_to_no_guest() {
    let mut rig = Rig::new();
    let send = rig.send();
    assert_eq!(rig.asks(EDITOR, send), Some(Ok(true)));
    let card = rig.proposal();
    assert!(card.sent.contains("Split this?") && !::share::wire::valid_proposal_id(&card.id), "no guest can name it: {card:?}");
    assert_eq!(card.threads, Some(ShareProposalThreads { path: PATH.into(), count: 1, diff: false }));
    let send = rig.send();
    assert_eq!(rig.asks(EDITOR, send), Some(Err(ThreadRefused::AlreadyWaiting)));

    let edit = rig.requests_on("aaaa").remove(1);
    assert_eq!(rig.asks(PARTICIPANT, edit), Some(Ok(false)));
    let again = rig.proposal();
    assert!(again.digest != card.digest && again.sent.contains("Words"), "the host approves the words as they are now");
    assert!(rig.hosted().decide_checked("sh-1", &card.id, Some(&card.digest), 3_000, ProposalState::Approved, by("Priya")).is_err(), "a digest of the old words approves nothing");

    rig.hosted().decide_checked("sh-1", &card.id, Some(&again.digest), 3_000, ProposalState::Approved, by("Priya")).unwrap();
    let ticket = rig.hosted().ticket_for_approved(&card.id).unwrap();
    assert!(!rig.hosted().threads.held().list(&doc(), 0).0[0].head.sent, "approved is not written");
    assert_eq!(rig.hosted().host_wrote(&ticket, "m-1"), Some(Some(card.id)));
    assert_eq!(rig.answer(EDITOR), Some(Ok(false)));
    assert!(rig.hosted().threads.held().list(&doc(), 0).0[0].head.sent);
    assert!(rig.hosted().threads_not_delivered("m-1"));
    assert!(!rig.hosted().threads.held().list(&doc(), 0).0[0].head.sent, "it did not arrive after all");
    for guest in [EDITOR, PARTICIPANT, VIEWER, LATE] {
        rig.hosted().tell_all_to(guest);
        assert!(!rig.heard(guest).iter().any(|msg| matches!(msg, HostMsg::Proposal { .. })), "guest {guest}");
    }
}

#[test]
fn a_send_that_waits_as_a_card_is_dropped_when_its_sender_or_the_documents_go() {
    let changes: [(&str, fn(&mut Rig)); 3] = [
        ("lowered", |rig| rig.hosted().set_role(EDITOR, ShareRole::Participant, by("Priya"), None, 3_000, "Priya").unwrap()),
        ("removed", |rig| drop(rig.shares.leave("sh-1", EDITOR))),
        ("off", |rig| assert!(rig.hosted().switch_documents(false))),
    ];
    for (name, change) in changes {
        let mut rig = Rig::new();
        let send = rig.send();
        assert_eq!(rig.asks(EDITOR, send), Some(Ok(true)));
        change(&mut rig);
        assert_eq!(rig.proposal().state, ProposalState::Dropped, "{name}");
        assert!(rig.hosted().sendings.is_empty(), "{name}");
    }
}

#[test]
fn a_send_in_the_agents_queue_is_taken_back_when_its_sender_a_comment_or_the_documents_go() {
    let changes: [(&str, fn(&mut Rig)); 5] = [
        ("lowered", |rig| rig.hosted().set_role(EDITOR, ShareRole::Participant, by("Priya"), None, 3_000, "Priya").unwrap()),
        ("removed", |rig| drop(rig.shares.leave("sh-1", EDITOR))),
        ("off", |rig| assert!(rig.hosted().switch_documents(false))),
        ("the comment was deleted", |rig| {
            let delete = rig.requests_on("aaaa").remove(3);
            assert_eq!(rig.asks(PARTICIPANT, delete), Some(Ok(false)));
        }),
        ("its author was lowered to Viewer", |rig| rig.hosted().set_role(PARTICIPANT, ShareRole::Viewer, by("Priya"), None, 3_000, "Priya").unwrap()),
    ];
    for (name, change) in changes {
        let mut rig = Rig::new();
        let ticket = rig.send_by_role();
        assert_eq!(rig.hosted().ticket_holds(&ticket), Some(Ok(())), "{name}");
        change(&mut rig);
        assert_eq!(rig.hosted().ticket_holds(&ticket), None, "{name}: the write that comes later sends nothing");
        assert_eq!(rig.proposal().state, ProposalState::Dropped, "{name}");
    }
}

#[test]
fn a_send_on_its_way_is_not_sent_when_its_sender_or_the_documents_go_before_the_write() {
    let changes: [(&str, fn(&mut Rig)); 3] = [
        ("lowered", |rig| rig.guest(EDITOR).role = ShareRole::Participant),
        ("removed", |rig| rig.guest(EDITOR).state = ShareGuestState::Removed),
        ("off", |rig| assert!(rig.documents().switch(false))),
    ];
    // The bare change, without what follows it: the write itself asks again.
    for (name, change) in changes {
        let mut rig = Rig::new();
        let ticket = rig.send_by_role();
        change(&mut rig);
        assert!(matches!(rig.hosted().ticket_holds(&ticket), Some(Err(_))), "{name}");
    }
}

#[test]
fn a_send_leaves_out_the_words_of_a_removed_guest_and_the_host_can_send_them() {
    let mut rig = Rig::new();
    rig.shares.leave("sh-1", PARTICIPANT);
    let send = rig.send();
    assert_eq!(rig.asks(EDITOR, send), Some(Err(ThreadRefused::NothingNew)));
    let (text, _, ticket) = rig.hosted().send_for_host(&send_doc(), u64::MAX).unwrap();
    assert!(text.contains("> Guest 2 (guest): Split this?"), "{text}");
    assert_eq!(rig.hosted().send_for_host(&send_doc(), u64::MAX), Err(ThreadRefused::AlreadyWaiting));
    assert_eq!(rig.hosted().host_wrote(&ticket, "m-1"), Some(None));
    assert_eq!(rig.hosted().send_for_host(&send_doc(), u64::MAX), Err(ThreadRefused::NothingNew));
}

#[test]
fn a_host_send_that_does_not_go_opens_its_threads_again() {
    let mut rig = Rig::new();
    let (_, _, ticket) = rig.hosted().send_for_host(&send_doc(), u64::MAX).unwrap();
    assert!(rig.hosted().host_did_not_send(&ticket, "taken out"));
    assert_eq!(rig.hosted().host_would_send(&send_doc()), 1);
}

#[test]
fn the_hosts_side_works_on_threads_and_not_while_the_documents_are_off() {
    let mut rig = Rig::new();
    let agent = Author::Agent { name: "claude".into() };
    rig.hosted().host_does(3_000, agent.clone(), "aaaa", HostAct::Reply("Done".into())).unwrap();
    assert_eq!(rig.hosted().host_does(3_000, agent.clone(), "aaaa", HostAct::Edit("c1".into(), "Mine".into())), Err(ThreadRefused::NotAllowed));
    rig.hosted().host_does(3_000, agent.clone(), "aaaa", HostAct::Resolve(true)).unwrap();
    let place = Place { quote: "one field".into(), line: 3, span: None, kinds: Vec::new() };
    rig.hosted().host_starts(3_000, agent.clone(), "bbbb".into(), &doc(), place.clone(), "And this").unwrap();
    rig.hosted().host_does(3_000, Author::Host { name: "Priya".into() }, "bbbb", HostAct::Delete("c1".into())).unwrap();
    rig.hosted().switch_documents(false);
    assert_eq!(rig.hosted().host_does(3_000, agent.clone(), "aaaa", HostAct::Reply("Hi".into())), Err(ThreadRefused::Gone));
    assert_eq!(rig.hosted().host_starts(3_000, agent, "cccc".into(), &doc(), place, "Hi"), Err(ThreadRefused::Gone));
}

#[test]
fn the_end_of_a_share_drops_its_threads_and_its_sends() {
    let mut rig = Rig::new();
    let send = rig.send();
    assert_eq!(rig.asks(EDITOR, send), Some(Ok(true)));
    rig.shares.end("sh-1", ktrlr_ops::agent::share::ShareEndReason::Stopped);
    assert!(rig.threads() == 0 && rig.hosted().sendings.is_empty());
    let reply = rig.requests_on("aaaa").remove(0);
    rig.shares.apply(Report::Thread { share: "sh-1".into(), guest: PARTICIPANT, msg: reply });
    assert_eq!(rig.threads(), 0);
}

#[test]
fn a_guest_that_opens_a_document_has_one_list_of_its_threads_wait() {
    let mut rig = Rig::new();
    let document = rig.document(PATH);
    (0..5).for_each(|_| rig.hosted().guest_opens(VIEWER, &document));
    let mut lists = 0;
    while let Ok(out) = rig.queues.get_mut(&VIEWER).unwrap().frames.try_recv() {
        if let Out::Threads { threads, document, sees_from, .. } = out {
            lists += 1;
            assert!(matches!(&frames(&threads, &document, &doc(), sees_from)[..], [HostMsg::Threads { total: 1, .. }]));
        }
    }
    assert_eq!(lists, 1);
}

#[test]
fn a_send_in_the_queue_is_not_trimmed_by_what_others_propose_and_take_back() {
    let mut rig = Rig::new();
    let ticket = rig.send_by_role();
    let id = rig.proposal().id;
    for n in 0..=super::super::proposals::KEPT_DECIDED {
        let other = format!("w{n}");
        let hosted = rig.hosted();
        assert!(hosted.propose(3_000, PARTICIPANT, other.clone(), "x".into()) && hosted.withdraw(3_000, PARTICIPANT, &other));
    }
    let hosted = rig.hosted();
    assert_eq!(hosted.tickets.remove(&ticket).map(|(_, proposal)| proposal), Some(id.clone()));
    hosted.finish_approval(&id, Ok(Some("m-1".into()))).unwrap();
    assert!(hosted.sendings.is_empty() && hosted.threads.held().list(&doc(), 0).0[0].head.sent);
}

#[test]
fn a_renamed_document_keeps_the_send_that_waits() {
    let mut rig = Rig::new();
    let send = rig.send();
    assert_eq!(rig.asks(EDITOR, send), Some(Ok(true)));
    let after = "plans/form.md";
    let folder = rig.root.path().join("acme/shop");
    std::fs::copy(folder.join(PATH), folder.join(after)).unwrap();
    std::fs::remove_file(folder.join(PATH)).unwrap();
    rig.hosted().threads_moved_to(PATH, after);
    rig.scan();
    rig.hosted().write_sends_again(3_000);
    let card = rig.proposal();
    assert_eq!((card.state, card.threads.map(|threads| threads.path)), (ProposalState::Waiting, Some(after.to_owned())));
}

#[test]
fn the_hosts_windows_hear_when_a_send_starts_and_when_its_threads_are_free_again() {
    let mut rig = Rig::new();
    let moved = |rig: &mut Rig| std::mem::take(&mut rig.hosted().threads_moved).into_iter().collect::<Vec<_>>();
    moved(&mut rig);
    let (_, _, ticket) = rig.hosted().send_for_host(&send_doc(), u64::MAX).unwrap();
    assert_eq!(moved(&mut rig), [send_doc()]);
    rig.hosted().host_did_not_send(&ticket, "taken out");
    assert_eq!(moved(&mut rig), [send_doc()]);
    let send = rig.send();
    assert_eq!(rig.asks(EDITOR, send), Some(Ok(true)));
    assert_eq!(moved(&mut rig), [send_doc()]);
    let id = rig.proposal().id;
    rig.hosted().decide_checked("sh-1", &id, None, 3_000, ProposalState::Rejected, by("Priya")).unwrap();
    assert_eq!(moved(&mut rig), [send_doc()]);
}

#[test]
fn one_look_at_a_document_waits_at_most() {
    let mut rig = Rig::new();
    (0..3).for_each(|_| rig.shares.look_at_threads("sh-1", PATH));
    rig.shares.look_at_threads("sh-1", "plans/other.md");
    assert_eq!(rig.work.try_iter().count(), 2);
}

/// A checkout whose src/form.rs changed: line 2 of the new file is added, line 2 of the old one removed.
struct DiffRig {
    rig: Rig,
    checkout: tempfile::TempDir,
    diff: Arc<SharedDiff>,
}

const FORM: &str = "src/form.rs";

impl DiffRig {
    /// Every guest but the late one reads the diff: the late one stands for an older ktrlr, which never asks for it.
    fn new() -> DiffRig {
        let mut rig = Rig::new();
        let checkout = tempfile::tempdir().unwrap();
        let dir = dunce::canonicalize(checkout.path()).unwrap();
        let git = |args: &[&str]| assert!(crate::repo_info::git(dir.to_str().unwrap(), args).unwrap().0, "git {args:?}");
        git(&["init", "-b", "main"]);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join(FORM), "fn form() {\n    street();\n}\n").unwrap();
        git(&["add", "."]);
        git(&["-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "-m", "first"]);
        std::fs::write(dir.join(FORM), "fn form() {\n    street_and_number();\n}\n").unwrap();
        let diff = Arc::new(SharedDiff::new("sh-1".into(), "s-1".into(), true, None));
        let mut diff_rig = DiffRig { rig: Rig::new(), checkout, diff: diff.clone() };
        std::mem::swap(&mut diff_rig.rig, &mut rig);
        diff_rig.read_again();
        diff_rig.rig.hosted().diff = Some(diff);
        for guest in [EDITOR, PARTICIPANT, VIEWER] {
            diff_rig.rig.guest(guest).reads_diff = true;
        }
        diff_rig
    }

    fn read_again(&mut self) -> super::super::diff::Moved {
        let dir = dunce::canonicalize(self.checkout.path()).unwrap();
        let (changes, range) = gitdiff::Repo::new(&dir).changes(&gitdiff::Target { base: gitdiff::Base::Uncommitted, ..Default::default() }).unwrap();
        self.diff.take(super::super::diff::read_of(&self.diff, dir, changes, range)).unwrap()
    }

    fn file(&self) -> String {
        self.diff.id_of(FORM).unwrap()
    }

    fn version(&self) -> String {
        self.diff.rows_of(FORM, &read_files).unwrap().version
    }

    fn start(&mut self, start: DiffPoint, end: DiffPoint) -> GuestMsg {
        let (req, file, version) = (self.rig.req(), self.file(), self.version());
        GuestMsg::StartDiffThread { req, file, version, start, end, text: "Two fields?".into() }
    }

    fn new_line(line: u32) -> DiffPoint {
        DiffPoint { side: ::share::wire::DiffSide::New, line }
    }

    fn diff_threads(&mut self) -> Vec<::share::wire::Thread> {
        self.rig.hosted().threads.held().list(&Board::Diff(FORM.into()), 0).0
    }
}

#[test]
fn a_diff_thread_starts_only_for_a_reader_on_the_rows_of_the_version_it_saw() {
    let mut d = DiffRig::new();
    let whole = d.start(DiffRig::new_line(1), DiffRig::new_line(2));
    assert_eq!(d.rig.asks(VIEWER, whole.clone()), Some(Err(ThreadRefused::NotAllowed)));
    assert_eq!(d.rig.asks(LATE, whole), Some(Err(ThreadRefused::Gone)), "a guest that never asked for the diff cannot comment on it");
    let GuestMsg::StartDiffThread { req, file, start, end, text, .. } = d.start(DiffRig::new_line(1), DiffRig::new_line(2)) else { unreachable!() };
    let stale = GuestMsg::StartDiffThread { req, file, version: "0".repeat(64), start, end, text };
    assert_eq!(d.rig.asks(PARTICIPANT, stale), Some(Err(ThreadRefused::DocumentChanged)), "another version than the host has");
    let reversed = d.start(DiffRig::new_line(2), DiffRig::new_line(1));
    assert_eq!(d.rig.asks(PARTICIPANT, reversed), Some(Err(ThreadRefused::DocumentChanged)));
    let GuestMsg::StartDiffThread { req, version, start, end, text, .. } = d.start(DiffRig::new_line(1), DiffRig::new_line(2)) else { unreachable!() };
    let other_file = GuestMsg::StartDiffThread { req, file: d.rig.document(PATH), version, start, end, text };
    assert_eq!(d.rig.asks(PARTICIPANT, other_file), Some(Err(ThreadRefused::Gone)), "a document's id is no file of the diff");
    assert!(d.diff_threads().is_empty());

    let start = d.start(DiffRig::new_line(1), DiffRig::new_line(2));
    assert_eq!(d.rig.asks(PARTICIPANT, start), Some(Ok(false)));
    let threads = d.diff_threads();
    assert_eq!(threads[0].head.quote, "fn form() {\n    street();\n    street_and_number();", "the quote is the host's rows from the first to the last, the removed one between them too");
    assert_eq!(threads[0].head.span, Some(DiffSpan { start: DiffRig::new_line(1), end: DiffRig::new_line(2) }));
}

#[test]
fn a_diff_thread_reaches_only_the_guests_that_read_the_diff() {
    let mut d = DiffRig::new();
    let start = d.start(DiffRig::new_line(2), DiffRig::new_line(2));
    for guest in [EDITOR, VIEWER, LATE] {
        d.rig.heard(guest);
    }
    d.rig.asks(PARTICIPANT, start);
    let changed = |heard: Vec<HostMsg>| heard.iter().filter(|msg| matches!(msg, HostMsg::ThreadChanged { .. })).count();
    assert_eq!(changed(d.rig.heard(EDITOR)), 1);
    assert_eq!(changed(d.rig.heard(VIEWER)), 1, "a Viewer reads the threads");
    assert_eq!(changed(d.rig.heard(LATE)), 0, "an older guest never gets a thread on the diff");
}

#[test]
fn a_diff_thread_takes_no_reply_while_the_diff_is_off_or_its_file_is_held() {
    let mut d = DiffRig::new();
    let start = d.start(DiffRig::new_line(2), DiffRig::new_line(2));
    d.rig.asks(PARTICIPANT, start);
    let thread = d.diff_threads()[0].head.id.clone();
    let reply = |d: &mut DiffRig| {
        let req = d.rig.req();
        let thread = thread.clone();
        d.rig.asks(EDITOR, GuestMsg::Reply { req, thread, text: "Yes".into() })
    };
    assert_eq!(reply(&mut d), Some(Ok(false)));

    let checkout = dunce::canonicalize(d.checkout.path()).unwrap();
    std::fs::write(checkout.join(FORM), "fn form() {\n    street_and_number();\n    // ghp_aBcDeFgHiJkLmNoPqRsTuVwXyZ0123456789\n}\n").unwrap();
    d.read_again();
    let file = d.file();
    d.diff.read(&[file], &read_files);
    assert_eq!(reply(&mut d), Some(Err(ThreadRefused::Gone)), "the file holds a key now, so it and its threads are held");
    assert_eq!(d.rig.hosted().host_does(3_000, Author::Host { name: "Priya".into() }, &thread, HostAct::Reply("x".into())), Err(ThreadRefused::Gone));

    std::fs::write(checkout.join(FORM), "fn form() {\n    street_and_number();\n}\n").unwrap();
    d.read_again();
    assert_eq!(reply(&mut d), Some(Ok(false)), "the key is gone, so the file is back");
    assert!(d.rig.hosted().switch_diff(false));
    assert_eq!(reply(&mut d), Some(Err(ThreadRefused::Gone)), "the diff is off");
}

#[test]
fn a_diff_thread_follows_its_rows_and_is_outdated_when_they_go() {
    let mut d = DiffRig::new();
    let start = d.start(DiffRig::new_line(2), DiffRig::new_line(2));
    d.rig.asks(PARTICIPANT, start);
    let checkout = dunce::canonicalize(d.checkout.path()).unwrap();
    std::fs::write(checkout.join(FORM), "// form\nfn form() {\n    street_and_number();\n}\n").unwrap();
    d.read_again();
    let (threads, diff) = (d.rig.hosted().threads.clone(), d.diff.clone());
    let found = found_on_diff(&threads, &diff, FORM, &read_files).unwrap();
    let changes = d.rig.hosted().threads.held().place_at(&Board::Diff(FORM.into()), &found, 3_000);
    assert_eq!(changes.len(), 1);
    let head = d.diff_threads()[0].head.clone();
    assert_eq!((head.span.map(|span| span.start), head.outdated), (Some(DiffRig::new_line(3)), false), "it moved down one line");

    std::fs::write(checkout.join(FORM), "fn form() {\n    street();\n}\n").unwrap();
    d.read_again();
    let found = found_on_diff(&threads, &diff, FORM, &read_files).unwrap();
    d.rig.hosted().threads.held().place_at(&Board::Diff(FORM.into()), &found, 4_000);
    assert!(d.diff_threads()[0].head.outdated, "the file left the diff, so the thread is outdated and stays on the host");
}

#[test]
fn a_git_failure_keeps_the_threads_where_they_were_and_looks_again_later() {
    let mut d = DiffRig::new();
    let start = d.start(DiffRig::new_line(2), DiffRig::new_line(2));
    d.rig.asks(PARTICIPANT, start);
    let (threads, diff) = (d.rig.hosted().threads.clone(), d.diff.clone());
    for state in [gitdiff::FileState::Error, gitdiff::FileState::Unavailable] {
        let failing = |_: &std::path::Path, _: &gitdiff::DiffRange, files: &[gitdiff::ChangedFile]| {
            files.iter().map(|file| gitdiff::FileDiff { path: file.path.clone(), state, version: String::new(), hunks: Vec::new(), error: Some("index.lock".into()) }).collect()
        };
        assert_eq!(found_on_diff(&threads, &diff, FORM, &failing).unwrap_err(), NoRows::Unreadable, "{state:?}");
    }
    let binary = |_: &std::path::Path, _: &gitdiff::DiffRange, files: &[gitdiff::ChangedFile]| {
        files.iter().map(|file| gitdiff::FileDiff { path: file.path.clone(), state: gitdiff::FileState::Binary, version: "v".into(), hunks: Vec::new(), error: None }).collect()
    };
    let found = found_on_diff(&threads, &diff, FORM, &binary).unwrap();
    assert_eq!(found.values().collect::<Vec<_>>(), [&None], "a file with no text is no failure: its threads lose their place at once");

    while d.rig.work.try_recv().is_ok() {}
    assert!(d.rig.shares.look_at_diff_later("sh-1", FORM, 10_000));
    d.rig.shares.look_at_diff_again(14_999);
    assert!(d.rig.work.try_recv().is_err(), "not due yet");
    d.rig.shares.look_at_diff_again(15_000);
    assert!(matches!(d.rig.work.try_recv(), Ok(ThreadWork::LookDiff { path, .. }) if path == FORM));
    d.rig.shares.look_at_diff_again(30_000);
    assert!(d.rig.work.try_recv().is_err(), "one look at a time");
    for _ in 1..MAX_FAILED_LOOKS {
        assert!(d.rig.shares.look_at_diff_later("sh-1", FORM, 10_000));
    }
    assert!(!d.rig.shares.look_at_diff_later("sh-1", FORM, 10_000), "a file that stays unreadable is left as it is until it changes");
    d.rig.shares.look_at_diff_again(u64::MAX / 2);
    assert!(d.rig.work.try_recv().is_err());
    assert!(d.rig.shares.look_at_diff_later("sh-1", FORM, 10_000), "a later failure starts over");
    d.rig.shares.diff_looked_at("sh-1", FORM);
    d.rig.shares.look_at_diff_again(u64::MAX / 2);
    assert!(d.rig.work.try_recv().is_err(), "a read that worked ends the looks again");

    d.rig.hosted().threads.held().place_at(&Board::Diff(FORM.into()), &found, 20_000);
    assert!(d.diff_threads()[0].head.outdated, "unlike a failed read, a file without text outdates the thread");
}

#[test]
fn a_send_of_the_diff_is_a_code_review_card_under_the_same_tickets_and_guests_read_one_line() {
    let mut d = DiffRig::new();
    let start = d.start(DiffRig::new_line(2), DiffRig::new_line(2));
    d.rig.asks(PARTICIPANT, start);
    let req = d.rig.req();
    assert_eq!(d.rig.asks(LATE, GuestMsg::SendDiffThreads { req, seen: u64::MAX }), Some(Err(ThreadRefused::NotAllowed)), "a Participant does not send");
    let req = d.rig.req();
    assert_eq!(d.rig.asks(EDITOR, GuestMsg::SendDiffThreads { req, seen: u64::MAX }), Some(Ok(true)), "an Editor's send waits as a card");
    let card = d.rig.proposal();
    assert_eq!(card.threads, Some(ShareProposalThreads { path: "the diff".into(), count: 1, diff: true }));
    assert!(card.text.starts_with("# Code Review Feedback\n\nI reviewed the changes in this session and have 1 piece of feedback:\n\n## 1. src/form.rs (line 2)\n"), "{}", card.text);
    assert!(card.text.contains("    |+    street_and_number();\n"), "the quote is indented under its heading, each row after its mark: {}", card.text);
    assert_eq!(thread_text::for_guests(&card.text).as_deref(), Some("1 thread on the diff"), "guests read the short line only");
    for guest in [PARTICIPANT, VIEWER, LATE] {
        assert!(d.rig.heard(guest).iter().all(|msg| !format!("{msg:?}").contains("Code Review")), "no guest gets the text");
    }

    let ticket = d.rig.hosted().ticket_for_approved(&card.id).expect("an approved send of the diff goes under a host ticket, as one of a document");
    assert_eq!(d.rig.hosted().proposal_of_host_ticket(&ticket), Some(card.id.as_str()));
    assert_eq!(d.rig.hosted().send_for_host(&SendBoard::Diff, u64::MAX), Err(ThreadRefused::AlreadyWaiting), "its threads are on their way");
    d.rig.hosted().drop_host_ticket(&ticket);
}

#[test]
fn the_hosts_send_of_the_diff_takes_a_ticket_and_needs_the_diff_on() {
    let mut d = DiffRig::new();
    let start = d.start(DiffRig::new_line(2), DiffRig::new_line(2));
    d.rig.asks(PARTICIPANT, start);
    let (text, count, ticket) = d.rig.hosted().send_for_host(&SendBoard::Diff, u64::MAX).unwrap();
    assert!(count == 1 && text.starts_with("# Code Review Feedback") && d.rig.hosted().has_host_ticket(&ticket));
    assert!(d.rig.hosted().host_did_not_send(&ticket, "the agent is gone"));
    assert!(d.rig.hosted().switch_diff(false));
    assert_eq!(d.rig.hosted().send_for_host(&SendBoard::Diff, u64::MAX), Err(ThreadRefused::Gone));
}

#[test]
fn a_send_of_the_diff_holds_only_threads_of_files_guests_are_shown_for_the_host_and_an_editor() {
    const NOTES: &str = "src/notes.txt";
    let mut d = DiffRig::new();
    let checkout = dunce::canonicalize(d.checkout.path()).unwrap();
    std::fs::write(checkout.join(NOTES), "deploy notes\n").unwrap();
    d.read_again();
    let start = d.start(DiffRig::new_line(2), DiffRig::new_line(2));
    d.rig.asks(PARTICIPANT, start);
    let (req, file, version) = (d.rig.req(), d.diff.id_of(NOTES).unwrap(), d.diff.rows_of(NOTES, &read_files).unwrap().version);
    d.rig.asks(PARTICIPANT, GuestMsg::StartDiffThread { req, file, version, start: DiffRig::new_line(1), end: DiffRig::new_line(1), text: "Old?".into() });
    assert_eq!(d.rig.hosted().host_would_send(&SendBoard::Diff), 2);
    let req = d.rig.req();
    assert_eq!(d.rig.asks(EDITOR, GuestMsg::SendDiffThreads { req, seen: u64::MAX }), Some(Ok(true)));
    assert_eq!(d.rig.proposal().threads.map(|threads| threads.count), Some(2));

    std::fs::write(checkout.join(NOTES), "deploy notes\ntoken ghp_aBcDeFgHiJkLmNoPqRsTuVwXyZ0123456789\n").unwrap();
    d.read_again();
    assert_eq!(d.diff.id_of(NOTES), None, "the list held the file");
    d.rig.hosted().write_sends_again(3_000);
    assert_eq!(d.rig.proposal().threads.map(|threads| threads.count), Some(1), "the send that waits drops the held file's thread");
    assert!(!d.rig.proposal().text.contains(NOTES));
    let card = d.rig.proposal().id;
    d.rig.hosted().drop_waiting(3_001, &card);
    assert_eq!(d.rig.hosted().host_would_send(&SendBoard::Diff), 1, "to_send counts only the shown file");
    let req = d.rig.req();
    assert_eq!(d.rig.asks(EDITOR, GuestMsg::SendDiffThreads { req, seen: u64::MAX }), Some(Ok(true)));
    assert_eq!(d.rig.proposal().threads.map(|threads| threads.count), Some(1), "an Editor's new send holds one");
    let (_, count, _) = d.rig.hosted().send_for_host(&SendBoard::Diff, u64::MAX).map_err(|e| format!("{e:?}")).unwrap_or_default();
    assert_eq!(count, 0, "the shown thread is on its way in the Editor's send, and the held one does not go");
}
