//! The documents a host shares, as this guest holds them: the list, and the ones a person here opened. A document is asked for by the id the
//! host gave it. The host is a stranger's machine: the list and the texts are cut to the limits an honest host keeps, and a text nobody here
//! asked for is dropped.

use std::collections::{HashSet, VecDeque};
use std::sync::Arc;

use ::share::wire::{DocumentKind, DocumentRef, GuestMsg, MAX_DIFF_ASK, MAX_DOCUMENTS, MAX_OPEN_DOCUMENTS, NoDocument, SharePart};
use ktrlr_ops::agent::share_documents::{JoinedDocument, JoinedDocumentIn, JoinedDocumentKind, JoinedDocumentRef, JoinedDocumentState, JoinedDocuments};
use ktrlr_proto::{ErrorKind, RpcError};

use tokio::time::Instant;

use super::gateway::RateBucket;
use super::guest::{Applied, Event, Joined, not_found};
use super::joined_threads::OnDocument;
use super::ops::own_id;
use crate::{Inner, State};

/// A list the host is still sending.
pub(super) struct Listing {
    total: usize,
    seen: usize,
    documents: Vec<DocumentRef>,
}

/// Takes one frame of a list into `pending` and answers the whole list once its last frame came. A frame that does not continue the
/// pending list ends it: the host sends lists whole and in order.
pub(super) fn take_frame(pending: &mut Option<Listing>, from: usize, total: usize, documents: Vec<DocumentRef>, left_out: usize) -> Option<Event> {
    let mut listing = match pending.take() {
        _ if from == 0 => Listing { total, seen: 0, documents: Vec::new() },
        Some(listing) if listing.seen == from && listing.total == total => listing,
        _ => return None,
    };
    if total > MAX_DOCUMENTS || documents.len() > total - listing.seen || (documents.is_empty() && total > 0) {
        return None;
    }
    listing.seen += documents.len();
    listing.documents.extend(documents.into_iter().filter_map(DocumentRef::cleaned));
    if listing.seen < total {
        *pending = Some(listing);
        return None;
    }
    Some(Event::Documents { documents: listing.documents, left_out })
}

/// What an event that holds documents weighs while it waits for the daemon thread.
pub(super) fn list_weight(documents: &[DocumentRef]) -> usize {
    documents.iter().map(|document| size_of::<DocumentRef>() + document.id.len() + document.title.len() + document.folder.len() + document.name.len()).sum()
}

/// What this guest asks about documents on one link: about `ASK_BURST` frames at once, then one a second. Any local caller can open documents, and the
/// host ends the link of a guest that sends more than 30 such frames at once or two a second.
const ASK_BURST: u64 = 12;
const ASKS_PER_SEC: u64 = 1;

/// The document frames that wait for their turn on a link.
pub(super) struct Asks {
    waiting: VecDeque<GuestMsg>,
    /// The documents the host holds open for this link.
    told: HashSet<String>,
    /// The files of the diff to open and to close, each sent as one frame.
    diff_open: Vec<String>,
    diff_close: Vec<String>,
    /// The files of the diff the host holds open for this link.
    diff_told: HashSet<String>,
    rate: RateBucket,
    next_at: Instant,
}

impl Asks {
    pub(super) fn new() -> Asks {
        Asks {
            waiting: VecDeque::new(),
            told: HashSet::new(),
            diff_open: Vec::new(),
            diff_close: Vec::new(),
            diff_told: HashSet::new(),
            rate: RateBucket::new(ASKS_PER_SEC, ASK_BURST),
            next_at: Instant::now(),
        }
    }

    /// The host named its parts without the documents: it forgot what was open, and nothing that waits means anything to it.
    pub(super) fn forget(&mut self) {
        self.waiting.clear();
        self.told.clear();
    }

    /// The same of the diff.
    pub(super) fn forget_diff(&mut self) {
        self.diff_open.clear();
        self.diff_close.clear();
        self.diff_told.clear();
    }

    /// Queues a document frame, or gives back a frame of another kind. Of the frames for one document only the last counts, and a close of one
    /// the host was never asked for is not sent, so at most `MAX_OPEN_DOCUMENTS` opens wait.
    pub(super) fn take(&mut self, msg: GuestMsg) -> Option<GuestMsg> {
        let msg = match msg {
            GuestMsg::OpenDiffFiles { ids } => {
                self.diff_close.retain(|id| !ids.contains(id));
                ids.into_iter().for_each(|id| {
                    if !self.diff_open.contains(&id) {
                        self.diff_open.push(id)
                    }
                });
                return None;
            }
            GuestMsg::CloseDiffFiles { ids } => {
                self.diff_open.retain(|id| !ids.contains(id));
                let told: Vec<String> = ids.into_iter().filter(|id| self.diff_told.contains(id) && !self.diff_close.contains(id)).collect();
                self.diff_close.extend(told);
                return None;
            }
            msg => msg,
        };
        let (GuestMsg::OpenDocument { id } | GuestMsg::CloseDocument { id }) = &msg else { return Some(msg) };
        self.waiting.retain(|waiting| !matches!(waiting, GuestMsg::OpenDocument { id: other } | GuestMsg::CloseDocument { id: other } if other == id));
        if matches!(msg, GuestMsg::OpenDocument { .. }) || self.told.contains(id) {
            self.waiting.push_back(msg);
        }
        None
    }

    /// The next frame, once it may go. Never ready while none waits. A close goes first: the host ignores an open past `MAX_OPEN_DOCUMENTS`.
    pub(super) async fn next(&mut self) -> GuestMsg {
        if self.waiting.is_empty() && self.diff_open.is_empty() && self.diff_close.is_empty() {
            return std::future::pending().await;
        }
        tokio::time::sleep_until(self.next_at).await;
        let now = Instant::now();
        self.next_at = now + self.rate.charge(now, 1);
        if !self.diff_close.is_empty() {
            let ids: Vec<String> = self.diff_close.drain(..self.diff_close.len().min(MAX_DIFF_ASK)).collect();
            ids.iter().for_each(|id| {
                self.diff_told.remove(id);
            });
            return GuestMsg::CloseDiffFiles { ids };
        }
        if self.waiting.is_empty() {
            let ids: Vec<String> = self.diff_open.drain(..self.diff_open.len().min(MAX_DIFF_ASK)).collect();
            self.diff_told.extend(ids.iter().cloned());
            return GuestMsg::OpenDiffFiles { ids };
        }
        let close = self.waiting.iter().position(|waiting| matches!(waiting, GuestMsg::CloseDocument { .. }));
        let msg = self.waiting.remove(close.unwrap_or(0)).expect("one waits");
        match &msg {
            GuestMsg::CloseDocument { id } => {
                self.told.remove(id);
            }
            GuestMsg::OpenDocument { id } => {
                self.told.insert(id.clone());
            }
            _ => {}
        }
        msg
    }
}

pub(super) struct Opened {
    pub(super) id: String,
    state: JoinedDocumentState,
    text: Arc<str>,
    revision: u64,
    pub(super) threads: OnDocument,
}

#[derive(Default)]
pub(super) struct Held {
    /// The host's list came since it last named the documents.
    listed: bool,
    list: Arc<Vec<DocumentRef>>,
    left_out: usize,
    pub(super) revision: u64,
    /// The documents read last at the end, at most `MAX_OPEN_DOCUMENTS`.
    opened: Vec<Opened>,
    /// Set by a welcome: the host forgot what was open on the link before, so the next list asks for it again.
    ask_again: bool,
}

impl Held {
    pub(super) fn opened_mut(&mut self) -> impl Iterator<Item = &mut Opened> {
        self.opened.iter_mut()
    }
}

fn state_of(why: Option<NoDocument>) -> JoinedDocumentState {
    match why {
        None => JoinedDocumentState::Ready,
        Some(NoDocument::TooBig) => JoinedDocumentState::TooBig,
        Some(NoDocument::Html) => JoinedDocumentState::Html,
        Some(NoDocument::Gone) => JoinedDocumentState::Gone,
        Some(NoDocument::Unreadable | NoDocument::Other) => JoinedDocumentState::Unreadable,
    }
}

impl Joined {
    pub(super) fn documents_welcomed(&mut self) {
        self.documents.ask_again = true;
    }

    /// The parts of the share as the host names them now. Without the documents, this guest drops the list and every text.
    pub(super) fn documents_named(&mut self, parts: &[SharePart]) {
        if !parts.contains(&SharePart::Documents) && (self.documents.listed || !self.documents.opened.is_empty()) {
            self.documents = Held { revision: self.documents.revision + 1, ..Held::default() };
        }
    }

    pub(super) fn documents_listed(&mut self, documents: Vec<DocumentRef>, left_out: usize) -> Applied {
        if !self.parts.contains(&SharePart::Documents) {
            return Applied::Ignored;
        }
        self.documents.listed = true;
        self.documents.list = Arc::new(documents);
        self.documents.left_out = left_out;
        self.documents.revision += 1;
        if std::mem::take(&mut self.documents.ask_again) {
            let Held { list, opened, .. } = &mut self.documents;
            for opened in opened.iter_mut().filter(|opened| !list.iter().any(|document| document.id == opened.id)) {
                (opened.state, opened.text, opened.revision) = (JoinedDocumentState::Gone, Arc::from(""), opened.revision + 1);
                opened.threads = OnDocument::default();
            }
            for opened in self.documents.opened.iter().filter(|opened| opened.state != JoinedDocumentState::Gone) {
                self.send(GuestMsg::OpenDocument { id: opened.id.clone() });
            }
        }
        Applied::Changed
    }

    pub(super) fn document_came(&mut self, id: String, text: String, why: Option<NoDocument>) -> Applied {
        let Some(opened) = self.documents.opened.iter_mut().find(|opened| opened.id == id) else { return Applied::Ignored };
        opened.state = state_of(why);
        opened.text = Arc::from(if why.is_none() { text } else { String::new() });
        opened.revision += 1;
        if opened.state == JoinedDocumentState::Gone {
            opened.threads = OnDocument::default();
        }
        Applied::Document(id)
    }

    /// The document as held, asked of the host when it is not.
    pub(super) fn read_document(&mut self, id: &str) -> Result<(JoinedDocumentState, Arc<str>, u64), RpcError> {
        let conflict = |message: &str| RpcError::new(ErrorKind::Conflict, format!("joined share {}: {message}", self.id));
        if let Some(at) = self.documents.opened.iter().position(|opened| opened.id == id) {
            let opened = self.documents.opened.remove(at);
            let answer = (opened.state, opened.text.clone(), opened.revision);
            self.documents.opened.push(opened);
            return Ok(answer);
        }
        if !self.parts.contains(&SharePart::Documents) {
            return Err(conflict("the host shares no documents"));
        }
        if self.is_over() {
            return Err(conflict("the share is over"));
        }
        let Some(listed) = self.documents.list.iter().find(|document| document.id == id) else {
            return Err(RpcError::new(ErrorKind::NotFound, format!("joined share {} lists no document {id}", self.id)).hint("ktrl share joined_documents lists them"));
        };
        if listed.kind != DocumentKind::Markdown {
            return Ok((JoinedDocumentState::Html, Arc::from(""), 0));
        }
        if self.documents.opened.len() >= MAX_OPEN_DOCUMENTS {
            let oldest = self.documents.opened.remove(0);
            self.send(GuestMsg::CloseDocument { id: oldest.id });
        }
        self.send(GuestMsg::OpenDocument { id: id.to_owned() });
        self.documents.opened.push(Opened { id: id.to_owned(), state: JoinedDocumentState::Loading, text: Arc::from(""), revision: 0, threads: OnDocument::default() });
        Ok((JoinedDocumentState::Loading, Arc::from(""), 0))
    }
}

/// `share.joined_documents`.
pub(super) fn list(state: &State, joined: &str) -> Result<JoinedDocuments, RpcError> {
    let id = own_id(joined);
    let held = &state.shares.joined.get(id).ok_or_else(|| not_found(id))?.documents;
    let kind = |kind| match kind {
        DocumentKind::Markdown => JoinedDocumentKind::Markdown,
        DocumentKind::Html => JoinedDocumentKind::Html,
        DocumentKind::Other => JoinedDocumentKind::Other,
    };
    let documents = held.list.iter().map(|d| JoinedDocumentRef { id: d.id.clone(), title: d.title.clone(), folder: d.folder.clone(), name: d.name.clone(), kind: kind(d.kind) }).collect();
    Ok(JoinedDocuments { joined: id.to_owned(), machine: sessions::LOCAL_MACHINE.to_owned(), documents, left_out: held.left_out, listed: held.listed, revision: held.revision })
}

/// `share.joined_document`. The front matter is read off the state lock: the text is a stranger's, up to 1 MiB.
pub(super) fn read(inner: &Inner, input: &JoinedDocumentIn) -> Result<JoinedDocument, RpcError> {
    let id = own_id(&input.joined);
    let (state, text, revision) = inner.state().shares.joined.get_mut(id).ok_or_else(|| not_found(id))?.read_document(&input.document)?;
    let (front_matter, body) = ktrlr_drive::split_front_matter(&text);
    let body_line = 1 + text[..text.len() - body.len()].matches('\n').count();
    Ok(JoinedDocument {
        joined: id.to_owned(),
        machine: sessions::LOCAL_MACHINE.to_owned(),
        document: input.document.clone(),
        state,
        front_matter,
        body: body.to_owned(),
        body_line: u32::try_from(body_line).unwrap_or(u32::MAX),
        revision,
    })
}

#[cfg(test)]
mod tests {
    use super::super::guest::{Command, Finale};
    use super::*;

    fn document(id: &str, name: &str) -> DocumentRef {
        DocumentRef { id: id.into(), title: name.into(), folder: String::new(), name: name.into(), kind: DocumentKind::Markdown }
    }

    fn documents(range: std::ops::Range<usize>) -> Vec<DocumentRef> {
        range.map(|n| document(&format!("d-{n}"), &format!("{n}.md"))).collect()
    }

    /// A joined share the host let in, with documents, and what it sends to the host.
    fn sharing(list: Vec<DocumentRef>) -> (Joined, tokio::sync::mpsc::UnboundedReceiver<Command>) {
        let (commands, sent) = tokio::sync::mpsc::unbounded_channel();
        let mut joined = Joined::new("sj-1".into(), "Alex".into(), 1, None, commands, Finale::default());
        welcome(&mut joined);
        joined.apply(Event::About { session: None, parts: vec![SharePart::Agent, SharePart::Documents] }, 3);
        assert_eq!(joined.apply(Event::Documents { documents: list, left_out: 0 }, 4), Applied::Changed);
        (joined, sent)
    }

    fn welcome(joined: &mut Joined) {
        joined.apply(Event::Welcomed { host: "hayden".into(), agent: "claude".into(), ends_at: Some(9), you: 1, role: None, can: Vec::new() }, 3);
    }

    fn sent(commands: &mut tokio::sync::mpsc::UnboundedReceiver<Command>) -> Vec<GuestMsg> {
        std::iter::from_fn(|| commands.try_recv().ok()).filter_map(|command| if let Command::Send(msg) = command { Some(msg) } else { None }).collect()
    }

    fn open(id: &str) -> GuestMsg {
        GuestMsg::OpenDocument { id: id.into() }
    }

    #[test]
    fn a_list_is_whole_only_when_its_frames_come_in_order_and_within_the_limit() {
        let mut pending = None;
        assert!(take_frame(&mut pending, 0, 3, documents(0..2), 0).is_none());
        let Some(Event::Documents { documents: whole, left_out: 4 }) = take_frame(&mut pending, 2, 3, documents(2..3), 4) else { panic!("the last frame completes the list") };
        assert_eq!(whole, documents(0..3));

        assert!(take_frame(&mut pending, 2, 3, documents(2..3), 0).is_none(), "a frame with no list before it");
        take_frame(&mut pending, 0, 3, documents(0..1), 0);
        assert!(take_frame(&mut pending, 2, 3, documents(2..3), 0).is_none() && pending.is_none(), "a frame that skips one ends the list");
        assert!(take_frame(&mut pending, 0, 1, documents(0..2), 0).is_none(), "more than it said");
        assert!(take_frame(&mut pending, 0, 2, Vec::new(), 0).is_none() && pending.is_none(), "a frame that brings nothing");
        assert!(take_frame(&mut pending, 0, MAX_DOCUMENTS + 1, documents(0..1), 0).is_none() && pending.is_none());
        assert!(matches!(take_frame(&mut pending, 0, 0, Vec::new(), 0), Some(Event::Documents { documents, .. }) if documents.is_empty()));
        let odd = vec![document("d-1", "../../x.md"), document("d-2", "ok.md")];
        assert!(matches!(take_frame(&mut pending, 0, 2, odd, 0), Some(Event::Documents { documents, .. }) if documents == [document("d-2", "ok.md")]));
    }

    #[test]
    fn a_text_nobody_here_asked_for_is_dropped() {
        let (mut joined, _sent) = sharing(documents(0..1));
        assert_eq!(joined.apply(Event::Document { id: "d-0".into(), text: "pushed".into(), why: None }, 5), Applied::Ignored);
        assert_eq!(joined.read_document("d-0").unwrap().0, JoinedDocumentState::Loading);
        assert_eq!(joined.apply(Event::Document { id: "d-0".into(), text: "asked".into(), why: None }, 6), Applied::Document("d-0".into()));
        assert_eq!(joined.apply(Event::Document { id: "d-0".into(), text: "ignored".into(), why: Some(NoDocument::TooBig) }, 7), Applied::Document("d-0".into()));
        let (state, text, revision) = joined.read_document("d-0").unwrap();
        assert_eq!((state, &*text, revision), (JoinedDocumentState::TooBig, "", 2));
    }

    #[test]
    fn the_seventeenth_document_closes_the_one_read_longest_ago() {
        let (mut joined, mut commands) = sharing(documents(0..17));
        for n in 0..16 {
            joined.read_document(&format!("d-{n}")).unwrap();
        }
        joined.read_document("d-0").unwrap();
        sent(&mut commands);
        joined.read_document("d-16").unwrap();
        assert_eq!(sent(&mut commands), [GuestMsg::CloseDocument { id: "d-1".into() }, open("d-16")]);
    }

    async fn all_of(asks: &mut Asks) -> Vec<GuestMsg> {
        let mut sent = Vec::new();
        while !asks.waiting.is_empty() {
            sent.push(asks.next().await);
        }
        sent
    }

    #[tokio::test(start_paused = true)]
    async fn what_waits_for_the_host_is_one_frame_per_document_with_the_closes_first() {
        let close = |id: &str| GuestMsg::CloseDocument { id: id.into() };
        let mut asks = Asks::new();
        let chat = GuestMsg::Typing { on: true };
        assert_eq!(asks.take(chat.clone()), Some(chat), "other frames do not wait");
        for msg in [open("a"), open("b"), close("b")] {
            asks.take(msg);
        }
        assert_eq!(all_of(&mut asks).await, [open("a")], "the host never heard of b");
        for msg in [close("a"), open("c"), open("a"), close("a")] {
            asks.take(msg);
        }
        assert_eq!(all_of(&mut asks).await, [close("a"), open("c")]);
        asks.take(open("d"));
        asks.forget();
        asks.take(close("c"));
        assert_eq!(all_of(&mut asks).await, [], "the host closed everything itself");
    }

    #[tokio::test(start_paused = true)]
    async fn a_caller_that_opens_documents_in_a_loop_stays_under_what_the_host_allows() {
        let mut asks = Asks::new();
        let started = Instant::now();
        for n in 0..40 {
            asks.take(open(&n.to_string()));
        }
        assert_eq!(all_of(&mut asks).await.len(), 40);
        assert!(started.elapsed().as_secs() >= 40 - ASK_BURST - 1, "{:?}", started.elapsed());
    }

    #[test]
    fn a_new_link_asks_again_for_what_is_open_and_a_document_that_went_meanwhile_is_gone() {
        let (mut joined, mut commands) = sharing(documents(0..2));
        joined.read_document("d-0").unwrap();
        joined.read_document("d-1").unwrap();
        joined.apply(Event::Document { id: "d-0".into(), text: "held".into(), why: None }, 5);
        assert_eq!(sent(&mut commands), [open("d-0"), open("d-1")]);
        welcome(&mut joined);
        joined.apply(Event::Documents { documents: documents(1..2), left_out: 0 }, 6);
        assert_eq!(sent(&mut commands), [open("d-1")]);
        assert_eq!(joined.read_document("d-0").unwrap().0, JoinedDocumentState::Gone);
        joined.apply(Event::Documents { documents: documents(1..2), left_out: 0 }, 7);
        assert_eq!(sent(&mut commands), [], "only the first list of a link asks again");
    }

    #[test]
    fn nothing_is_sent_to_a_host_that_names_no_documents_and_what_was_held_goes_when_they_go_off() {
        let (mut joined, mut commands) = sharing(documents(0..1));
        joined.read_document("d-0").unwrap();
        sent(&mut commands);
        joined.apply(Event::About { session: None, parts: vec![SharePart::Agent] }, 5);
        assert!(joined.documents.list.is_empty() && joined.documents.opened.is_empty());
        assert_eq!(joined.read_document("d-0").unwrap_err().kind(), ErrorKind::Conflict);
        assert_eq!(joined.apply(Event::Documents { documents: documents(0..1), left_out: 0 }, 6), Applied::Ignored);
        assert_eq!(sent(&mut commands), []);
    }
}
