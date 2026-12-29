//! The documents a host shares, as this guest holds them: the list, and the ones a person here opened. A document is asked for by the id the
//! host gave it. The host is a stranger's machine: the list and the texts are cut to the limits an honest host keeps, and a text nobody here
//! asked for is dropped.

use std::sync::Arc;

use ::share::wire::{DocumentKind, DocumentRef, GuestMsg, MAX_DOCUMENTS, MAX_OPEN_DOCUMENTS, NoDocument, SharePart};
use ktrlr_ops::agent::share_documents::{JoinedDocument, JoinedDocumentIn, JoinedDocumentKind, JoinedDocumentRef, JoinedDocumentState, JoinedDocuments};
use ktrlr_proto::{ErrorKind, RpcError};

use super::guest::{Applied, Event, Joined, not_found};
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

struct Opened {
    id: String,
    state: JoinedDocumentState,
    text: Arc<str>,
    revision: u64,
}

#[derive(Default)]
pub(super) struct Held {
    list: Arc<Vec<DocumentRef>>,
    left_out: usize,
    pub(super) revision: u64,
    /// The documents read last at the end, at most `MAX_OPEN_DOCUMENTS`.
    opened: Vec<Opened>,
    /// Set by a welcome: the host forgot what was open on the link before, so the next list asks for it again.
    ask_again: bool,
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
        if !parts.contains(&SharePart::Documents) && (!self.documents.list.is_empty() || !self.documents.opened.is_empty()) {
            self.documents = Held { revision: self.documents.revision + 1, ..Held::default() };
        }
    }

    pub(super) fn documents_listed(&mut self, documents: Vec<DocumentRef>, left_out: usize) -> Applied {
        if !self.parts.contains(&SharePart::Documents) {
            return Applied::Ignored;
        }
        self.documents.list = Arc::new(documents);
        self.documents.left_out = left_out;
        self.documents.revision += 1;
        if std::mem::take(&mut self.documents.ask_again) {
            let Held { list, opened, .. } = &mut self.documents;
            for opened in opened.iter_mut().filter(|opened| !list.iter().any(|document| document.id == opened.id)) {
                (opened.state, opened.text, opened.revision) = (JoinedDocumentState::Gone, Arc::from(""), opened.revision + 1);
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
        Applied::Document(id)
    }

    /// The document as held, asked of the host when it is not.
    fn read_document(&mut self, id: &str) -> Result<(JoinedDocumentState, Arc<str>, u64), RpcError> {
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
            return Err(RpcError::new(ErrorKind::NotFound, format!("joined share {} lists no document {id}", self.id)).hint("ktrl share joined-documents lists them"));
        };
        if listed.kind != DocumentKind::Markdown {
            return Ok((JoinedDocumentState::Html, Arc::from(""), 0));
        }
        if self.documents.opened.len() >= MAX_OPEN_DOCUMENTS {
            let oldest = self.documents.opened.remove(0);
            self.send(GuestMsg::CloseDocument { id: oldest.id });
        }
        self.send(GuestMsg::OpenDocument { id: id.to_owned() });
        self.documents.opened.push(Opened { id: id.to_owned(), state: JoinedDocumentState::Loading, text: Arc::from(""), revision: 0 });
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
    Ok(JoinedDocuments { joined: id.to_owned(), machine: sessions::LOCAL_MACHINE.to_owned(), documents, left_out: held.left_out, revision: held.revision })
}

/// `share.joined_document`. The front matter is read off the state lock: the text is a stranger's, up to 1 MiB.
pub(super) fn read(inner: &Inner, input: &JoinedDocumentIn) -> Result<JoinedDocument, RpcError> {
    let id = own_id(&input.joined);
    let (state, text, revision) = inner.state().shares.joined.get_mut(id).ok_or_else(|| not_found(id))?.read_document(&input.document)?;
    let (front_matter, body) = ktrlr_drive::split_front_matter(&text);
    Ok(JoinedDocument { joined: id.to_owned(), machine: sessions::LOCAL_MACHINE.to_owned(), document: input.document.clone(), state, front_matter, body: body.to_owned(), revision })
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
