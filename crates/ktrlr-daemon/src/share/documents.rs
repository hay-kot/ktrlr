//! The documents guests of a share read: every Markdown and HTML file in the Drive project of the session's repo, or none. The host makes a
//! random id per document for this share, and a guest names a document only by it. An id becomes text in one place, `SharedDocuments::read`,
//! when the writer of a guest's link is ready to send it: a switch, a delete or a move between the request and that moment counts. A read goes
//! through `Root::read_inside`, so nothing outside the project goes over whatever links the folder holds.
//!
//! Listing reads the head of every file, so it runs on a thread of its own (`start_worker`), never under the state lock and never on the thread
//! that applies what guests send.

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use ::share::MAX_FRAME;
use ::share::wire::{DocumentKind, DocumentRef, HostMsg, MAX_DOCUMENT_BYTES, MAX_DOCUMENTS, MAX_OPEN_DOCUMENTS, NoDocument, ThreadRefused, valid_document_id};
use ktrlr_drive::{DriveError, Entry, EntryKind, ProjectKind, Root};
use ktrlr_ops::agent::share::ShareGuestState;
use tokio::sync::mpsc::{Sender, UnboundedReceiver};
use tokio::sync::oneshot;
use tokio::time::Instant;

use super::gateway::Outbox;
use super::{Guest, Hosted, Shares, changed};
use crate::{Inner, lock};

/// The least time between two sends of the same document to one guest: an agent that writes a file many times in a row costs one text per
/// pause, and the last one is the newest.
const DOCUMENT_PAUSE: Duration = Duration::from_secs(1);

/// How long one document may take to read before the guest is told it cannot be read.
const READ_WAIT: Duration = Duration::from_secs(10);

/// The entries one list frame carries, in bytes of JSON.
const LIST_BUDGET: usize = 512 * 1024;

/// The Drive project a share of `session` can show: its repo's. None for a workspace chat and for a session without a repo, also when the
/// repo reads as one of Drive's own folders, such as `shared`.
pub(super) fn project_of(session: &sessions::Session) -> Option<String> {
    let repo = session.repo.as_str();
    let is_repo = ktrlr_drive::split_project(repo) == Some((repo, "")) && ProjectKind::of(repo) == ProjectKind::Repo;
    (session.workspace.is_none() && is_repo).then(|| repo.to_owned())
}

/// The documents of one share. The daemon's state, the scan thread and the writer of each guest hold it. Its lock is never held while a disk is read.
pub(crate) struct SharedDocuments {
    project: String,
    held: Mutex<Held>,
}

#[derive(Default)]
struct Held {
    on: bool,
    /// Counts the switches, so a list made before one is told from a list made after it.
    switches: u64,
    root: PathBuf,
    by_id: HashMap<String, Known>,
    /// The id of each path that is in the project now.
    ids: HashMap<String, String>,
    /// None until the first scan since the documents were switched on.
    list: Option<Listed>,
    /// Why the project cannot be listed.
    problem: Option<String>,
}

struct Known {
    path: String,
    kind: EntryKind,
    /// The modified time and size of the last scan.
    stamp: (String, u64),
}

#[derive(Clone, PartialEq)]
pub(crate) struct Listed {
    documents: Arc<Vec<DocumentRef>>,
    left_out: usize,
    /// `Held::switches` when it was made.
    switches: u64,
}

#[cfg(test)]
impl Listed {
    pub(super) fn documents(&self) -> &[DocumentRef] {
        &self.documents
    }
}

/// What a scan found different from the one before.
pub(super) struct Moved {
    list: Option<Listed>,
    /// Ids whose document changed or is gone.
    touched: Vec<String>,
    /// The paths whose text is new or changed: the threads on them may have moved.
    again: Vec<String>,
}

fn without_text(id: &str, why: NoDocument) -> HostMsg {
    HostMsg::Document { id: id.to_owned(), text: String::new(), why: Some(why) }
}

impl SharedDocuments {
    pub(super) fn new(project: String, on: bool) -> SharedDocuments {
        SharedDocuments { project, held: Mutex::new(Held { on, ..Held::default() }) }
    }

    pub(super) fn on(&self) -> bool {
        lock(&self.held).on
    }

    /// Off forgets every id, so an id from before a later on opens nothing. Answers whether it changed.
    pub(super) fn switch(&self, on: bool) -> bool {
        let mut held = lock(&self.held);
        if held.on == on {
            return false;
        }
        *held = Held { on, switches: held.switches + 1, ..Held::default() };
        true
    }

    /// The project as the Drive ops name it.
    pub(super) fn project_id(&self) -> String {
        crate::drive::project_id(&self.project)
    }

    pub(super) fn problem(&self) -> Option<String> {
        lock(&self.held).problem.clone()
    }

    /// Answers whether it changed.
    fn set_problem(&self, problem: Option<String>) -> bool {
        let mut held = lock(&self.held);
        let problem = problem.filter(|_| held.on);
        std::mem::replace(&mut held.problem, problem.clone()) != problem
    }

    pub(super) fn listed(&self) -> Option<Listed> {
        lock(&self.held).list.clone()
    }

    fn knows(&self, id: &str) -> bool {
        lock(&self.held).by_id.contains_key(id)
    }

    /// The path of document `id`, while it is shared.
    pub(super) fn path_of(&self, id: &str) -> Option<String> {
        let held = lock(&self.held);
        held.by_id.get(id).filter(|_| held.on).map(|known| known.path.clone())
    }

    pub(super) fn id_of(&self, path: &str) -> Option<String> {
        let held = lock(&self.held);
        held.ids.get(path).filter(|_| held.on).cloned()
    }

    /// Where the document at `path` is on this computer.
    pub(super) fn file_of(&self, path: &str) -> Option<String> {
        let held = lock(&self.held);
        held.ids.get(path).filter(|_| held.on).map(|_| held.root.join(&self.project).join(path).display().to_string())
    }

    pub(super) fn is_of(&self, project: &str) -> bool {
        self.project == project
    }

    /// The text of Markdown document `id`, read as a guest's own read is. Reads the disk.
    pub(super) fn markdown(&self, id: &str) -> Result<String, ThreadRefused> {
        match self.read(id) {
            HostMsg::Document { text, why: None, .. } => Ok(text),
            HostMsg::Document { why: Some(NoDocument::Gone), .. } => Err(ThreadRefused::Gone),
            _ => Err(ThreadRefused::Other),
        }
    }

    /// Whether `msg`, a frame about threads, may go out now: only while its document is shared. True for any other frame.
    pub(super) fn may_send_threads(&self, msg: &HostMsg) -> bool {
        match msg {
            HostMsg::Threads { document, .. } | HostMsg::ThreadChanged { document, .. } | HostMsg::ThreadGone { document, .. } => self.path_of(document).is_some(),
            _ => true,
        }
    }

    /// Takes in what is in the project under `root` now. None while the documents are off.
    pub(super) fn scanned(&self, root: &Root, found: Vec<Entry>) -> Option<Moved> {
        let mut held = lock(&self.held);
        if !held.on {
            return None;
        }
        let held = &mut *held;
        let mut touched = Vec::new();
        let mut again = Vec::new();
        if held.root != root.path() {
            touched.extend(held.by_id.drain().map(|(id, _)| id));
            held.ids.clear();
            held.root = root.path().to_owned();
        }
        let left_out = found.len().saturating_sub(MAX_DOCUMENTS);
        let mut documents = Vec::with_capacity(found.len() - left_out);
        let mut ids = HashMap::with_capacity(found.len() - left_out);
        for entry in found.into_iter().take(MAX_DOCUMENTS) {
            let stamp = (entry.modified, entry.size);
            let id = held.ids.remove(&entry.path).unwrap_or_else(|| free_id(&held.by_id));
            let (folder, name) = entry.path.rsplit_once('/').unwrap_or(("", &entry.path));
            let kind = if entry.kind == EntryKind::Html { DocumentKind::Html } else { DocumentKind::Markdown };
            let listed = DocumentRef { id: id.clone(), title: entry.title.unwrap_or_default(), folder: folder.to_owned(), name: name.to_owned(), kind };
            if let Some(listed) = listed.cleaned() {
                documents.push(listed);
            }
            let before = held.by_id.insert(id.clone(), Known { path: entry.path.clone(), kind: entry.kind, stamp: stamp.clone() });
            if before.as_ref().is_some_and(|before| before.stamp != stamp) {
                touched.push(id.clone());
            }
            if before.is_none_or(|before| before.stamp != stamp) {
                again.push(entry.path.clone());
            }
            ids.insert(entry.path, id);
        }
        // What is left has no file any more.
        for id in std::mem::replace(&mut held.ids, ids).into_values() {
            held.by_id.remove(&id);
            touched.push(id);
        }
        let now = Listed { documents: Arc::new(documents), left_out, switches: held.switches };
        let list = (held.list.as_ref() != Some(&now)).then(|| now.clone());
        held.list = Some(now);
        Some(Moved { list, touched, again })
    }

    /// Document `id` as a guest may read it at this moment. Reads the disk: call it where blocking is fine.
    pub(super) fn read(&self, id: &str) -> HostMsg {
        let (root, path, kind) = {
            let held = lock(&self.held);
            let Some(known) = held.by_id.get(id).filter(|_| held.on) else { return without_text(id, NoDocument::Gone) };
            (Root::new(held.root.clone()), known.path.clone(), known.kind)
        };
        if kind != EntryKind::Markdown {
            return without_text(id, NoDocument::Html);
        }
        let bytes = match root.read_inside(&self.project, &path, MAX_DOCUMENT_BYTES as u64) {
            Ok(bytes) => bytes,
            Err(DriveError::TooLarge { .. }) => return without_text(id, NoDocument::TooBig),
            Err(DriveError::NotFound(_) | DriveError::Invalid(_) | DriveError::Conflict(_)) => return without_text(id, NoDocument::Gone),
            Err(DriveError::Io { .. } | DriveError::Index(_)) => return without_text(id, NoDocument::Unreadable),
        };
        let Ok(text) = String::from_utf8(bytes) else { return without_text(id, NoDocument::Unreadable) };
        let msg = HostMsg::Document { id: id.to_owned(), text, why: None };
        // JSON writes some characters as six bytes, so a text under the limit can still pass the frame.
        let fits = serde_json::to_vec(&msg).is_ok_and(|frame| frame.len() <= MAX_FRAME as usize);
        if fits { msg } else { without_text(id, NoDocument::TooBig) }
    }

    /// Whether `listed`, queued a while ago, may still go out: a guest that reads slowly must not get names after the documents went off.
    pub(super) fn may_list(&self, listed: &Listed) -> bool {
        let held = lock(&self.held);
        held.on && held.switches == listed.switches
    }

    /// Whether `msg`, read a moment ago, may still go out: a text only while its document is shared, and nothing once the documents are off.
    pub(super) fn may_send(&self, msg: &HostMsg) -> bool {
        let held = lock(&self.held);
        match msg {
            HostMsg::Document { why: Some(_), .. } => held.on,
            HostMsg::Document { id, .. } => held.on && held.by_id.contains_key(id),
            _ => false,
        }
    }
}

fn free_id(taken: &HashMap<String, Known>) -> String {
    loop {
        let id = ktrlr_kernel::random_id("d-");
        if !taken.contains_key(&id) {
            return id;
        }
    }
}

/// Reads document `id` off the async threads. One that takes longer than `READ_WAIT` is given up on.
async fn read(documents: Arc<SharedDocuments>, id: String) -> HostMsg {
    let work = tokio::task::spawn_blocking({
        let id = id.clone();
        move || documents.read(&id)
    });
    match tokio::time::timeout(READ_WAIT, work).await {
        Ok(Ok(msg)) => msg,
        _ => without_text(&id, NoDocument::Unreadable),
    }
}

/// A document that was read for the writer. The next one is read once `sent` is dropped, so one text per guest is under way.
pub(super) struct Read {
    pub(super) msg: HostMsg,
    pub(super) sent: oneshot::Sender<()>,
}

/// Reads what `asked` names for one guest, one document at a time, and hands it to the guest's writer. An id leaves `waiting` before its
/// read, so a change during the read has it sent again.
pub(super) async fn feed(documents: Arc<SharedDocuments>, mut asked: UnboundedReceiver<String>, waiting: Arc<Mutex<HashSet<String>>>, to_writer: Sender<Read>) {
    let mut due: VecDeque<(Instant, String)> = VecDeque::new();
    let mut sent_at: HashMap<String, Instant> = HashMap::new();
    loop {
        let next = due.iter().enumerate().min_by_key(|(_, (at, _))| *at).map(|(index, (at, _))| (index, *at));
        let id = tokio::select! {
            biased;
            id = asked.recv() => {
                let Some(id) = id else { return };
                let at = sent_at.get(&id).map_or_else(Instant::now, |at| *at + DOCUMENT_PAUSE);
                due.push_back((at, id));
                continue;
            }
            Some(id) = async {
                let (index, at) = next?;
                tokio::time::sleep_until(at).await;
                due.remove(index).map(|(_, id)| id)
            } => id,
            () = to_writer.closed() => return,
        };
        lock(&waiting).remove(&id);
        let msg = read(documents.clone(), id.clone()).await;
        let (sent, done) = oneshot::channel();
        if to_writer.send(Read { msg, sent }).await.is_err() {
            return;
        }
        let _ = done.await;
        let now = Instant::now();
        sent_at.retain(|_, at| *at + DOCUMENT_PAUSE > now);
        sent_at.insert(id, now);
    }
}

/// The list as frames that each stay under `LIST_BUDGET`. An empty list is one frame.
pub(super) fn list_frames(listed: &Listed) -> Vec<HostMsg> {
    let total = listed.documents.len();
    let mut frames = Vec::new();
    let (mut part, mut from, mut size) = (Vec::new(), 0, 0);
    for (at, document) in listed.documents.iter().enumerate() {
        let bytes = serde_json::to_vec(document).map_or(0, |json| json.len());
        if !part.is_empty() && size + bytes > LIST_BUDGET {
            frames.push(HostMsg::Documents { from, total, documents: std::mem::take(&mut part), left_out: listed.left_out });
            (from, size) = (at, 0);
        }
        size += bytes;
        part.push(document.clone());
    }
    frames.push(HostMsg::Documents { from, total, documents: part, left_out: listed.left_out });
    frames
}

impl Hosted {
    pub(super) fn shows_documents(&self) -> bool {
        self.documents.as_ref().is_some_and(|documents| documents.on())
    }

    /// The list, for a guest that was let in, came back or fell behind, and again what it has open.
    pub(super) fn tell_documents_to(&self, open: &[String], out: &Outbox) {
        if let Some(listed) = self.documents.as_ref().and_then(|documents| documents.listed()) {
            out.push_list(listed);
            open.iter().for_each(|id| out.push_document(id));
        }
    }

    /// The threads of each document guest `guest` has open.
    pub(super) fn tell_threads_to(&self, guest: &Guest, out: &Outbox) {
        guest.open_documents.iter().for_each(|id| out.push_threads(self.threads.clone(), id, guest.threads_from));
    }

    /// Guest `guest` opens document `id`. Ignored, and the link stays, for a guest that is not let in, while documents are off, and past
    /// `MAX_OPEN_DOCUMENTS`: a switch can cross the request. An id this share does not know gets the answer of a deleted document.
    pub(super) fn guest_opens(&mut self, guest: u8, id: &str) {
        let Some(documents) = self.documents.as_ref().filter(|documents| documents.on()) else { return };
        let Some(guest) = self.guests.iter_mut().find(|g| g.id == guest && g.state == ShareGuestState::Allowed) else { return };
        let Some(out) = guest.out.as_ref().filter(|_| valid_document_id(id)) else { return };
        if !documents.knows(id) {
            out.push(without_text(id, NoDocument::Gone));
            return;
        }
        if !guest.open_documents.iter().any(|open| open == id) {
            if guest.open_documents.len() >= MAX_OPEN_DOCUMENTS {
                return;
            }
            guest.open_documents.push(id.to_owned());
        }
        out.push_document(id);
        out.push_threads(self.threads.clone(), id, guest.threads_from);
    }

    pub(super) fn guest_closes(&mut self, guest: u8, id: &str) {
        if let Some(guest) = self.guests.iter_mut().find(|g| g.id == guest) {
            guest.open_documents.retain(|open| open != id);
        }
    }

    /// Switches the documents for every guest at once. Answers whether that changed anything.
    pub(super) fn switch_documents(&mut self, on: bool) -> bool {
        if !self.documents.as_ref().is_some_and(|documents| documents.switch(on)) {
            return false;
        }
        let about = self.about();
        for guest in &mut self.guests {
            guest.open_documents.clear();
            if let Some(out) = guest.out.as_ref().filter(|_| guest.state == ShareGuestState::Allowed) {
                out.push(about.clone());
            }
        }
        self.write_sends_again(crate::share::thread_requests::wall_clock());
        true
    }

    /// The guests that are in hear of what a scan found.
    fn documents_moved(&mut self, moved: &Moved) {
        let Some(documents) = self.documents.clone() else { return };
        for guest in self.guests.iter_mut().filter(|g| g.state == ShareGuestState::Allowed) {
            let Some(out) = &guest.out else { continue };
            if let Some(listed) = &moved.list {
                out.push_list(listed.clone());
            }
            for id in moved.touched.iter().filter(|id| guest.open_documents.contains(id)) {
                out.push_document(id);
            }
            guest.open_documents.retain(|id| documents.knows(id));
        }
    }
}

/// Whose documents to list again.
pub(crate) enum Look {
    Share(String),
    /// The shares of a Drive project, or every share.
    Project(Option<String>),
}

impl Shares {
    pub(super) fn look_at_documents(&self, look: Look) {
        if let Some(tx) = self.documents_tx.as_ref().filter(|_| self.hosted.values().any(Hosted::shows_documents)) {
            let _ = tx.send(look);
        }
    }

    /// The shares `asked` names that show documents now, each once.
    fn shares_to_list(&self, asked: &[Look]) -> BTreeSet<String> {
        let wants = |hosted: &Hosted, look: &Look| match look {
            Look::Share(id) => hosted.id == *id,
            Look::Project(None) => true,
            Look::Project(Some(project)) => hosted.documents.as_ref().is_some_and(|documents| documents.project == *project),
        };
        self.hosted.values().filter(|hosted| hosted.shows_documents() && asked.iter().any(|look| wants(hosted, look))).map(|hosted| hosted.id.clone()).collect()
    }
}

/// The Drive changed: in `project` (its folder under the root), or anywhere. Called with no lock held.
pub(crate) fn drive_changed(inner: &Inner, project: Option<&str>) {
    inner.state().shares.look_at_documents(Look::Project(project.map(str::to_owned)));
}

/// Starts the thread that lists the documents. It ends when the daemon drops its sender (`shutdown`).
pub(super) fn start_worker(inner: &Arc<Inner>, looks: mpsc::Receiver<Look>) {
    let reach = Arc::downgrade(inner);
    let spawned = std::thread::Builder::new().name("share-documents".into()).spawn(move || {
        while let Ok(first) = looks.recv() {
            let asked: Vec<Look> = std::iter::once(first).chain(looks.try_iter()).collect();
            let Some(inner) = reach.upgrade() else { return };
            let shares = inner.state().shares.shares_to_list(&asked);
            for share in shares {
                list_share(&inner, &share);
            }
        }
    });
    if let Err(e) = spawned {
        tracing::warn!("cannot start the share documents thread: {e}");
    }
}

fn list_share(inner: &Inner, share: &str) {
    let documents = inner.state().shares.hosted.get(share).and_then(|hosted| hosted.documents.clone());
    let Some(documents) = documents else { return };
    // The person who set the Drive root may have put it behind a link. That link is followed here, once per scan; a link below the root never is.
    let root = crate::drive::root(inner);
    let root = root.path().canonicalize().map_or(root, Root::new);
    let (found, problem) = match root.documents_inside(&documents.project) {
        Ok(found) => (found, None),
        // The folder comes with the first document.
        Err(DriveError::NotFound(_)) => (Vec::new(), None),
        Err(e) => (Vec::new(), Some(e.to_string())),
    };
    let mut state = inner.state();
    if documents.set_problem(problem) {
        changed(&mut state, vec![share.to_owned()]);
    }
    if let Some(moved) = documents.scanned(&root, found)
        && let Some(hosted) = state.shares.hosted.get_mut(share)
    {
        hosted.documents_moved(&moved);
        // The text of a send names the file, which a rename moved.
        hosted.write_sends_again(crate::share::thread_requests::wall_clock());
        let commented: Vec<String> =
            hosted.threads.held().boards().filter_map(super::threads::Board::document).filter(|path| moved.again.iter().any(|again| again == path)).map(str::to_owned).collect();
        commented.iter().for_each(|path| state.shares.look_at_threads(share, path));
        crate::share::publish_threads(&mut state);
    }
}
