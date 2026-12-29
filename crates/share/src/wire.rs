//! The share wire protocol for one conversation. The host's gateway and the guest's daemon speak only this: transcript
//! rows and status out, proposed text in. These types are this crate's own, not the daemon's conversation items, so a
//! new item field never reaches guests until the gateway maps it on purpose.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use crate::diff_wire::{
    DiffFileRef, DiffFileState, DiffHunk, DiffPoint, DiffRow, DiffRowKind, DiffSide, DiffSpan, DiffStatus, MAX_DIFF_ASK, MAX_DIFF_FILES, MAX_DIFF_PATH_BYTES, MAX_DIFF_ROW_BYTES, MAX_DIFF_SPAN_ROWS,
    clean_diff_hunks, clean_diff_path, valid_diff_version,
};

pub const PROTOCOL_VERSION: u32 = 1;

/// The longest proposal id a guest may choose, in characters.
pub const MAX_PROPOSAL_ID_CHARS: usize = 64;
/// The longest share id a guest may name in its hello, in characters.
pub const MAX_SHARE_ID_CHARS: usize = 64;
/// The longest proposed message, in bytes of UTF-8.
pub const MAX_PROPOSAL_BYTES: usize = 8 * 1024;

/// The longest id a host gives a document, in characters.
pub const MAX_DOCUMENT_ID_CHARS: usize = 64;
/// The most documents a share lists. The host says how many it left out, and a guest keeps no more.
pub const MAX_DOCUMENTS: usize = 5_000;
/// The most documents one guest has open at once. A guest closes one before it opens the next.
pub const MAX_OPEN_DOCUMENTS: usize = 16;
/// The largest document that goes to a guest, in bytes. One that passes `MAX_FRAME` only once it is written as JSON is too big as well.
pub const MAX_DOCUMENT_BYTES: usize = 1024 * 1024;

/// The longest comment in a thread, in bytes of UTF-8, and the longest quote it can be on, in characters. As Ktrlr Cloud's.
pub const MAX_THREAD_TEXT_BYTES: usize = 8 * 1024;
pub const MAX_QUOTE_CHARS: usize = 2_000;
/// The most comments one thread holds, and the most text in them, in bytes: a thread always fits one frame.
pub const MAX_THREAD_COMMENTS: usize = 200;
pub const MAX_THREAD_BYTES: usize = 256 * 1024;
/// The most threads a guest takes for one document. The host limits what each person starts, and this is above what they all can start together.
pub const MAX_THREADS: usize = 6_000;

/// The longest chat line, in bytes of UTF-8.
pub const MAX_CHAT_BYTES: usize = 1000;

/// The largest frame a host reads from a guest, far below `MAX_FRAME`: a host decodes a guest's frame whole before it checks it, and a frame
/// of nested JSON takes many times its size while it decodes. The largest honest frame is a comment of `MAX_THREAD_TEXT_BYTES` control
/// characters, which JSON writes six bytes each, on a quote of `MAX_QUOTE_CHARS`: about 57 KiB (`every_honest_guest_frame_fits_the_guest_limit`).
pub const MAX_GUEST_FRAME: u32 = 64 * 1024;

/// The longest guest name, in characters.
pub const MAX_NAME_CHARS: usize = 64;

/// A guest's name as the host may show it, or none when it shows nothing (`is_blank`), is too long, or holds control or text-direction
/// characters. The name sits next to the check words in the host's Allow prompt, so it must not be able to restyle or
/// reorder that line.
pub fn clean_name(name: &str) -> Option<String> {
    let name = name.trim();
    let shown = |c: char| !c.is_control() && !matches!(c, '\u{200E}' | '\u{200F}' | '\u{061C}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}');
    (!is_blank(name) && name.chars().count() <= MAX_NAME_CHARS && name.chars().all(shown)).then(|| name.to_owned())
}

/// The most tasks a share lists. The host says how many it left out, and a guest keeps no more.
pub const MAX_TASKS: usize = 500;
/// The longest title of a task or of the epic above it, in characters.
pub const MAX_TASK_TITLE_CHARS: usize = 200;
/// The longest text of a task and the longest comment, in bytes of UTF-8. A longer one is cut.
pub const MAX_TASK_TEXT_BYTES: usize = 64 * 1024;
pub const MAX_TASK_COMMENT_BYTES: usize = 16 * 1024;
/// The most comments of one task, the newest ones.
pub const MAX_TASK_COMMENTS: usize = 200;

/// `text` without the characters that could move the cursor, reorder its neighbours or hide words: every control character but line breaks
/// and tabs, and every text-direction or zero-width mark.
pub(crate) fn shown_chars(text: &str) -> impl Iterator<Item = char> {
    text.chars().filter(|&c| matches!(c, '\n' | '\t') || !(c.is_control() || matches!(c, '\u{200B}'..='\u{200F}' | '\u{061C}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2069}' | '\u{FEFF}')))
}

/// A task's text or comment as both sides keep it, cut to `max` bytes. Answers whether it was cut.
pub fn clean_task_text(text: &str, max: usize) -> (String, bool) {
    let mut kept = String::new();
    for c in shown_chars(text) {
        if kept.len() + c.len_utf8() > max {
            return (kept, true);
        }
        kept.push(c);
    }
    (kept, false)
}

/// Chat text as the host keeps it and a guest shows it: `shown_chars` with at most `MAX_CHAT_BREAKS` line breaks. A chat line sits next to the
/// agent's replies and the host's own lines, so it must not be able to stand in for them.
pub fn clean_chat_text(text: &str) -> String {
    let mut breaks = 0;
    shown_chars(text)
        .map(|c| match c {
            '\n' if breaks >= MAX_CHAT_BREAKS => ' ',
            '\n' => {
                breaks += 1;
                c
            }
            c => c,
        })
        .collect()
}

/// The longest session name a guest is told, in characters. The host cuts a longer one.
pub const MAX_SESSION_CHARS: usize = 120;

/// A session's name as a guest may read it: one line, without the marks `clean_chat_text` drops, cut to `MAX_SESSION_CHARS`. None when
/// nothing of it shows.
pub fn clean_session(name: &str) -> Option<String> {
    let line = clean_chat_text(name).split_whitespace().collect::<Vec<_>>().join(" ");
    let line: String = line.chars().take(MAX_SESSION_CHARS).collect();
    (!is_blank(&line)).then_some(line)
}

/// The most line breaks a chat line keeps; later ones read as spaces, so one line cannot fill a screen with empty rows.
pub const MAX_CHAT_BREAKS: usize = 10;

/// A guest's place in a share: from 1, counting up. A share never gives an id to a second guest, so a proposal or a row never changes owner.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct GuestId(pub u8);

/// What a guest sends. The host checks every message (`validate`) and closes the link on anything else.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum GuestMsg {
    /// The guest's first frame. Its name came through the sealed pairing, which is the one the host shows.
    Hello {
        version: u32,
        /// The share this guest was welcomed to, said again on a redial so a host that holds the same endpoint in more than one share
        /// puts the guest back in the right one. Absent on the first dial, before any welcome.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        share: Option<String>,
    },
    /// `id` is the guest's own name for the proposal, used to withdraw it.
    Propose {
        id: String,
        text: String,
    },
    Withdraw {
        id: String,
    },
    /// The guest is typing a message (`on`) or stopped. Only a guest whose `can` lists `Typing` sends it; the host reads it as a ping
    /// that lasts a few seconds.
    Typing {
        on: bool,
    },
    /// A line of chat between the people of the share. `id` is the guest's own name for the line, as for a proposal; the host sends the line back to
    /// every guest, the sender included. Only a guest whose `can` lists `Chat` sends it. The agent never reads it.
    Chat {
        id: String,
        text: String,
    },
    /// The guest answers a question or a command approval the host's agent asks, by the share's id for it (`RowTool.ask`). Only a guest whose
    /// `can` lists `Answer` sends it, so a host that does not know this frame never gets it. The host decides it against the guest's role and
    /// the share's command level when it arrives, and says how it went in `HostMsg::Answered`.
    Answer {
        ask: String,
        allow: bool,
        /// By question, the picked options or typed text. Empty for a plain allow or deny.
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        answers: BTreeMap<String, Vec<String>>,
        /// Why it is denied, for the agent to read.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
    },
    /// The guest asks the host's agent to stop. Only a guest whose `can` lists `Stop` sends it. The host ignores it from a guest that is no Editor
    /// when it arrives, and keeps the link.
    Stop,
    /// The guest opens a document of the list: the host sends its text, and again each time it changes. `id` is the one the host gave the
    /// document for this share, never a path. A guest sends this only while `About` lists `Documents`: an older host ends the link on it.
    OpenDocument {
        id: String,
    },
    /// The guest no longer shows the document.
    CloseDocument {
        id: String,
    },
    /// A comment on a passage of a document the guest has open. `req` is the guest's own name for the request, which the host's `ThreadAnswer`
    /// says again. `quote` is the passage as the guest's window shows it and `line` where it is in the text, both only to find it in the
    /// host's file. No frame about a thread names its author: that is the guest of the connection. A guest sends these only while its
    /// `can` lists `Comment`, and `SendThreads` only with `SendThreads`: an older host ends the link on them.
    StartThread {
        req: String,
        document: String,
        quote: String,
        line: u32,
        text: String,
    },
    Reply {
        req: String,
        thread: String,
        text: String,
    },
    EditComment {
        req: String,
        thread: String,
        comment: String,
        text: String,
    },
    DeleteComment {
        req: String,
        thread: String,
        comment: String,
    },
    ResolveThread {
        req: String,
        thread: String,
        resolved: bool,
    },
    /// The open threads of a document go to the agent. `seen` is the highest revision this guest was sent for the document, so nothing it
    /// did not see goes along.
    SendThreads {
        req: String,
        document: String,
        seen: u64,
    },
    /// The guest shows these files of the diff: the host sends their hunks, and again when the list moves and the guest asks again. Ids are
    /// the host's, from the newest `DiffFiles`. The first of these also starts the threads of the diff for this guest. A guest sends these only
    /// while `About` lists `Diff`: an older host ends the link on them.
    OpenDiffFiles {
        ids: Vec<String>,
    },
    CloseDiffFiles {
        ids: Vec<String>,
    },
    /// A comment on rows of a file of the diff, from `start` to `end` in one hunk, at the `version` of the file the guest was sent. The host
    /// takes the quote from its own rows. Sent only with `Comment` in `can` and `Diff` in `About`.
    StartDiffThread {
        req: String,
        file: String,
        version: String,
        start: DiffPoint,
        end: DiffPoint,
        text: String,
    },
    /// The open threads of the whole diff go to the agent, up to revision `seen` as for documents. Sent only with `SendThreads` in `can`.
    SendDiffThreads {
        req: String,
        seen: u64,
    },
    Leave,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum WireError {
    #[error("the guest speaks share protocol {0}, this host {PROTOCOL_VERSION}")]
    Version(u32),
    #[error("the proposal id is empty, over {MAX_PROPOSAL_ID_CHARS} characters or has a character outside A-Z, a-z, 0-9, _ and -")]
    ProposalId,
    #[error("the message is empty or over {MAX_PROPOSAL_BYTES} bytes")]
    Text,
    #[error("the chat id is empty, over {MAX_PROPOSAL_ID_CHARS} characters or has a character outside A-Z, a-z, 0-9, _ and -, or the line is empty or over {MAX_CHAT_BYTES} bytes")]
    Chat,
    #[error("the share id is empty or over {MAX_SHARE_ID_CHARS} characters")]
    ShareId,
    #[error("the document id is empty, over {MAX_DOCUMENT_ID_CHARS} characters or has a character outside A-Z, a-z, 0-9, _ and -")]
    DocumentId,
    #[error(
        "the answer names no ask of A-Z, a-z, 0-9, _ and - up to {MAX_PROPOSAL_ID_CHARS} characters, answers over {MAX_ANSWER_QUESTIONS} questions or {MAX_ANSWER_PICKS} picks for one, or holds over {MAX_PROPOSAL_BYTES} bytes of text"
    )]
    Answer,
    #[error("an id of a thread, a comment or a request is empty, over {MAX_PROPOSAL_ID_CHARS} characters or has a character outside A-Z, a-z, 0-9, _ and -")]
    ThreadId,
    #[error("the frame names no file of the diff, over {MAX_DIFF_ASK} files, or a file id outside A-Z, a-z, 0-9, _ and -")]
    DiffFiles,
    #[error("the place on the diff has a side other than new or old, a line 0, or a version that is not 64 hex digits")]
    DiffPlace,
}

/// The most questions one `GuestMsg::Answer` answers.
pub const MAX_ANSWER_QUESTIONS: usize = 8;
/// The most options or lines one question's answer holds.
pub const MAX_ANSWER_PICKS: usize = 16;

/// Whether an answer stays inside its limits: a valid ask id, at most `MAX_ANSWER_QUESTIONS` questions of at most `MAX_ANSWER_PICKS` picks, no blank
/// question or pick, and at most `MAX_PROPOSAL_BYTES` of text in the questions, the picks and the message together, so the frame stays under
/// `MAX_GUEST_FRAME` as a proposal does.
fn answer_fits(ask: &str, answers: &BTreeMap<String, Vec<String>>, message: Option<&str>) -> bool {
    let bytes: usize = answers.iter().map(|(question, picks)| question.len() + picks.iter().map(String::len).sum::<usize>()).sum::<usize>() + message.map_or(0, str::len);
    valid_proposal_id(ask)
        && answers.len() <= MAX_ANSWER_QUESTIONS
        && answers.iter().all(|(question, picks)| !is_blank(question) && !picks.is_empty() && picks.len() <= MAX_ANSWER_PICKS && picks.iter().all(|pick| !is_blank(pick)))
        && message.is_none_or(|message| !is_blank(message))
        && bytes <= MAX_PROPOSAL_BYTES
}

/// Whether `text` shows nothing: only whitespace, control and format characters, and the fillers that render blank (Hangul fillers,
/// braille blank). `str::trim` keeps most of these, so a message of them would pass an emptiness check and show the host an empty box.
pub fn is_blank(text: &str) -> bool {
    text.chars().all(|c| c.is_whitespace() || c.is_control() || draws_nothing(c))
}

/// A character that draws nothing: a soft hyphen, a zero-width or direction mark, a blank filler, a variation selector or a tag.
fn draws_nothing(c: char) -> bool {
    matches!(c,
        '\u{ad}' | '\u{34f}' | '\u{600}'..='\u{605}' | '\u{61c}' | '\u{6dd}' | '\u{70f}' | '\u{8e2}' | '\u{115f}' | '\u{1160}'
        | '\u{17b4}' | '\u{17b5}' | '\u{180b}'..='\u{180f}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}'
        | '\u{2060}'..='\u{206f}' | '\u{2800}' | '\u{3164}' | '\u{fe00}'..='\u{fe0f}' | '\u{feff}' | '\u{ffa0}'
        | '\u{fff9}'..='\u{fffb}' | '\u{1bca0}'..='\u{1bca3}' | '\u{1d173}'..='\u{1d17a}' | '\u{e0001}' | '\u{e0020}'..='\u{e007f}'
        | '\u{e0100}'..='\u{e01ef}')
}

/// A proposal id: 1 to `MAX_PROPOSAL_ID_CHARS` of `A-Z a-z 0-9 _ -`. Ids are shown to the host and typed into `ktrl share approve`, so
/// nothing that could hide or restyle text is allowed.
pub fn valid_proposal_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= MAX_PROPOSAL_ID_CHARS && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// A document id a host could have made: 1 to `MAX_DOCUMENT_ID_CHARS` of `A-Z a-z 0-9 _ -`, so nothing that reads as a path.
pub fn valid_document_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= MAX_DOCUMENT_ID_CHARS && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// A task id a host could have made for a share, by the rule of a proposal id.
pub fn valid_task_id(id: &str) -> bool {
    valid_proposal_id(id)
}

/// An id of a thread, a comment or a request about one, by the rule of a proposal id.
pub fn valid_thread_id(id: &str) -> bool {
    valid_proposal_id(id)
}

/// The most characters of an agent's reason for an ask that a row carries.
pub const MAX_ASK_REASON_CHARS: usize = 500;

/// An agent's reason for an ask as the host and its guests show it: its own words as plain text on one line, without the characters that
/// hide or reorder words or draw nothing (tags can carry words no one sees), cut to `MAX_ASK_REASON_CHARS` with an ellipsis. None when
/// nothing of it shows.
pub fn clean_ask_reason(text: &str) -> Option<String> {
    let plain: String = shown_chars(text).filter(|&c| !draws_nothing(c)).map(|c| if c.is_whitespace() { ' ' } else { c }).collect();
    let words = plain.split(' ').filter(|word| !word.is_empty()).collect::<Vec<_>>().join(" ");
    if is_blank(&words) {
        return None;
    }
    if words.chars().count() <= MAX_ASK_REASON_CHARS {
        return Some(words);
    }
    let cut: String = words.chars().take(MAX_ASK_REASON_CHARS - 1).collect();
    Some(format!("{}\u{2026}", cut.trim_end()))
}

/// A comment as both sides keep it: without the characters that hide or reorder words. None when nothing of it shows or it is over
/// `MAX_THREAD_TEXT_BYTES`.
pub fn clean_comment(text: &str) -> Option<String> {
    let kept: String = shown_chars(text).collect();
    (text.len() <= MAX_THREAD_TEXT_BYTES && !is_blank(&kept)).then_some(kept)
}

impl GuestMsg {
    /// The request id of a frame about threads.
    pub fn thread_request(&self) -> Option<&str> {
        match self {
            GuestMsg::StartThread { req, .. }
            | GuestMsg::Reply { req, .. }
            | GuestMsg::EditComment { req, .. }
            | GuestMsg::DeleteComment { req, .. }
            | GuestMsg::ResolveThread { req, .. }
            | GuestMsg::SendThreads { req, .. }
            | GuestMsg::StartDiffThread { req, .. }
            | GuestMsg::SendDiffThreads { req, .. } => Some(req),
            _ => None,
        }
    }

    pub fn validate(&self) -> Result<(), WireError> {
        let bounded = |s: &str, max: usize| !s.trim().is_empty() && s.chars().count() <= max;
        if self.thread_request().is_some_and(|req| !valid_thread_id(req)) {
            return Err(WireError::ThreadId);
        }
        match self {
            GuestMsg::Hello { version, .. } if *version != PROTOCOL_VERSION => Err(WireError::Version(*version)),
            GuestMsg::Hello { share: Some(share), .. } if !bounded(share, MAX_SHARE_ID_CHARS) => Err(WireError::ShareId),
            GuestMsg::Propose { id, .. } | GuestMsg::Withdraw { id } if !valid_proposal_id(id) => Err(WireError::ProposalId),
            GuestMsg::Propose { text, .. } if is_blank(text) || text.len() > MAX_PROPOSAL_BYTES => Err(WireError::Text),
            GuestMsg::Chat { id, text } if !valid_proposal_id(id) || is_blank(text) || text.len() > MAX_CHAT_BYTES => Err(WireError::Chat),
            GuestMsg::OpenDocument { id } | GuestMsg::CloseDocument { id } if !valid_document_id(id) => Err(WireError::DocumentId),
            GuestMsg::Answer { ask, answers, message, .. } if !answer_fits(ask, answers, message.as_deref()) => Err(WireError::Answer),
            GuestMsg::StartThread { document, .. } | GuestMsg::SendThreads { document, .. } if !valid_document_id(document) => Err(WireError::DocumentId),
            GuestMsg::Reply { thread, .. } | GuestMsg::ResolveThread { thread, .. } if !valid_thread_id(thread) => Err(WireError::ThreadId),
            GuestMsg::EditComment { thread, comment, .. } | GuestMsg::DeleteComment { thread, comment, .. } if !valid_thread_id(thread) || !valid_thread_id(comment) => Err(WireError::ThreadId),
            GuestMsg::OpenDiffFiles { ids } | GuestMsg::CloseDiffFiles { ids } if ids.is_empty() || ids.len() > MAX_DIFF_ASK || !ids.iter().all(|id| valid_document_id(id)) => {
                Err(WireError::DiffFiles)
            }
            GuestMsg::StartDiffThread { file, .. } if !valid_document_id(file) => Err(WireError::DiffFiles),
            GuestMsg::StartDiffThread { version, start, end, .. } if !valid_diff_version(version) || !(DiffSpan { start: *start, end: *end }).valid() => Err(WireError::DiffPlace),
            _ => Ok(()),
        }
    }
}

/// What the host sends.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HostMsg {
    /// The host let the guest in.
    Welcome {
        version: u32,
        host: String,
        agent: String,
        ends_at: Option<u64>,
        you: GuestId,
        /// The share's id on the host, which the guest says again in the hello of a redial. Empty from a host that does not send it.
        #[serde(default)]
        share: String,
        /// What the host lets this guest do. Absent from a host that has no roles: the guest then reads itself as a Participant.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        role: Option<Role>,
        /// The capabilities of `role` right now. A guest draws and sends only what this lists.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        can: Vec<Can>,
        /// Who answers the agent's questions and command approvals. Absent from an older host, and for an agent that never asks.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        level: Option<CommandLevel>,
    },
    Denied,
    /// The whole transcript the guest may see; `Row` and `Status` updates follow. A transcript too big for one frame
    /// continues in `more` `Row` frames that come right after it, oldest first. A host that does not send `more` sends
    /// every row in the snapshot or leaves the guest to take the rest as live rows.
    Snapshot {
        rows: Vec<Row>,
        status: Status,
        #[serde(default)]
        more: usize,
    },
    Row {
        row: Row,
    },
    Status {
        status: Status,
    },
    Guests {
        guests: Vec<Presence>,
    },
    Proposal {
        proposal: Proposal,
    },
    Ended {
        reason: EndReason,
        at: u64,
    },
    /// The host moved the end of the share. Sent to a guest that was let in; `Welcome` carries the end for one that comes later.
    Ends {
        ends_at: u64,
    },
    /// The bytes of an image a row names, sent once per image on this link and never inside a `Row`, so a row that updates does not
    /// send them again. It follows the row that names it. `data` is base64 and at most 512 KiB of image; a `note` in place of `data`
    /// says why the host did not send the image. A guest that does not know this frame skips it.
    Image {
        id: String,
        #[serde(default)]
        media_type: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        data: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
    },
    /// The host changed this guest's role. `by` is the host's name, for the guest's note.
    Role {
        role: Role,
        #[serde(default)]
        can: Vec<Can>,
        #[serde(default)]
        by: String,
    },
    /// Who is typing a message right now, sent to every allowed guest when the set changes. The host is `Typist` 0.
    Typing {
        who: Vec<Typist>,
    },
    /// A line of chat, sent to every allowed guest, the sender included. The lines before it come in `ChatHistory`.
    Chat {
        line: ChatLine,
    },
    /// The chat so far, oldest first, for a guest that was let in, came back or fell behind: it replaces the lines the guest holds. A guest
    /// that does not know this frame skips it and has the lines sent from then on.
    ChatHistory {
        lines: Vec<ChatLine>,
    },
    /// What the share is called and which parts it has, for a guest that was let in, and again when either changes. A guest that does not
    /// know this frame skips it.
    About {
        #[serde(default)]
        session: String,
        #[serde(default)]
        parts: Vec<SharePart>,
    },
    /// The documents of the share from place `from` on. `from` 0 starts a new list, which is whole once `total` documents came and then
    /// takes the place of the one the guest holds. `left_out` counts the documents past `MAX_DOCUMENTS`. A guest that does not know this
    /// frame skips it.
    Documents {
        from: usize,
        total: usize,
        documents: Vec<DocumentRef>,
        #[serde(default)]
        left_out: usize,
    },
    /// A document this guest has open, as it is now: the whole text of its file, or `why` there is none.
    Document {
        id: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        why: Option<NoDocument>,
    },
    /// The tasks of the shared session, each after its parent, for a guest that was let in and again when the list changes. It replaces the
    /// list the guest holds: a task that is not in it is gone, its text too. `left_out` counts the tasks past `MAX_TASKS`. The guest asks for
    /// nothing. A guest that does not know this frame skips it.
    Tasks {
        tasks: Vec<TaskRef>,
        #[serde(default)]
        left_out: usize,
    },
    /// The text and the comments of one task of the list, sent after the list and again when they change.
    Task {
        id: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        text: String,
        /// Oldest first.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        comments: Vec<TaskComment>,
        /// How many older comments the host left out.
        #[serde(default)]
        earlier: usize,
        /// Whether the text or a comment is not whole.
        #[serde(default)]
        cut: bool,
    },
    /// The share's command level changed. Sent to every allowed guest; an Editor gets a `Role` with its new `can` before it. `None`: the host names
    /// no level, and the guest shows none. A guest that does not know this frame skips it.
    Level {
        #[serde(default)]
        level: Option<CommandLevel>,
    },
    /// How the host took this guest's `GuestMsg::Answer`. `ok` false: nothing reached the agent, and `why` says why in words for the guest's
    /// screen. A guest that does not know this frame skips it.
    Answered {
        ask: String,
        ok: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        why: Option<String>,
    },
    /// The threads of a document this guest has open, in parts as `Documents` is: `from` 0 starts a new list, whole once `total` threads
    /// came. It can come before the document's text. `revision` is the highest one the list holds: a `ThreadChanged` that is not newer
    /// is in it already.
    Threads {
        document: String,
        revision: u64,
        from: usize,
        total: usize,
        threads: Vec<Thread>,
    },
    /// One thread of an open document as it stands, with the one comment that is new, was edited or was deleted.
    ThreadChanged {
        document: String,
        head: ThreadHead,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        comment: Option<ThreadComment>,
    },
    ThreadGone {
        document: String,
        thread: String,
    },
    /// The answer to a request about a thread, for the guest that made it: `why` when it was refused. `waiting` says a send waits for the
    /// host, and a second answer follows when that is decided.
    ThreadAnswer {
        req: String,
        #[serde(default)]
        waiting: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        why: Option<ThreadRefused>,
    },
    /// The changed files of the shared session's diff, in parts as `Documents`: `from` 0 starts a new list, whole once `total` came.
    /// `revision` counts up with every new list; a file frame of an older one is stale. `left_out` counts the files past `MAX_DIFF_FILES` and
    /// the paths no guest may read. A guest that does not know this frame skips it.
    DiffFiles {
        revision: u64,
        from: usize,
        total: usize,
        files: Vec<DiffFileRef>,
        #[serde(default)]
        left_out: usize,
    },
    /// The hunks of one file this guest asked for, as they were at list `revision`. `version` is the one a thread on it names, empty unless
    /// `state` is `text`.
    DiffFile {
        id: String,
        revision: u64,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        version: String,
        state: DiffFileState,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        hunks: Vec<DiffHunk>,
    },
}

/// A thread on a passage of a document: its head, and its comments oldest first.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Thread {
    pub head: ThreadHead,
    pub comments: Vec<ThreadComment>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadHead {
    pub id: String,
    /// Rises with each change of the thread.
    pub revision: u64,
    /// The passage as the host's file has it, without the marks that start a line.
    pub quote: String,
    /// Where the passage starts in the file, from 1.
    pub line: u32,
    /// The document changed and no longer has the passage; `line` is where it was.
    #[serde(default)]
    pub outdated: bool,
    pub by: ThreadAuthor,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_by: Option<ThreadAuthor>,
    /// The agent has everything people wrote in it.
    #[serde(default)]
    pub sent: bool,
    /// For a thread on the diff, the rows it covers; `line` is then where they start on their side. An older guest never gets such a thread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub span: Option<DiffSpan>,
}

/// `at` is in milliseconds since 1970, by the host's clock.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadComment {
    pub id: String,
    pub by: ThreadAuthor,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
    pub at: u64,
    #[serde(default)]
    pub edited: bool,
    /// Taken away, and `text` is empty. Only a thread's first comment stays so, while others follow it.
    #[serde(default)]
    pub deleted: bool,
}

/// Who wrote, by the host's word. No `guest` is the host's side: its person, or an agent when `agent` is set.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadAuthor {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guest: Option<GuestId>,
    pub name: String,
    #[serde(default)]
    pub agent: bool,
}

/// Why a request about a thread did not go through.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThreadRefused {
    /// The document, the thread or the comment is not there for this guest. The host does not say which, nor whether it ever was.
    Gone,
    NotAllowed,
    /// The passage is not in the file as it is now.
    DocumentChanged,
    /// The comment is empty or over `MAX_THREAD_TEXT_BYTES`, or the quote is empty or over `MAX_QUOTE_CHARS`.
    TooLong,
    TooMany,
    TooFast,
    /// Every thread with something new is on its way to the agent already.
    AlreadyWaiting,
    NothingNew,
    /// The host turned a send down.
    TurnedDown,
    /// A send went out and did not reach the agent.
    NotDelivered,
    #[serde(other)]
    Other,
}

/// One document of the list. `folder` is where it is in the project (`plans/old`, empty at the top) and `name` its file name. A guest reads
/// both only to show the tree and to follow a link from one document to another; it opens a document by `id`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocumentRef {
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub folder: String,
    pub name: String,
    pub kind: DocumentKind,
}

/// The longest title, folder and file name of a document in the list, in characters.
const MAX_TITLE_CHARS: usize = 200;
const MAX_FOLDER_CHARS: usize = 512;
const MAX_FILE_NAME_CHARS: usize = 255;

impl DocumentRef {
    /// The entry as both sides keep it: one clean line per field, cut to its limit. None for an id no host makes, a name that shows
    /// nothing or holds a separator, and a folder that is no plain relative one.
    pub fn cleaned(self) -> Option<DocumentRef> {
        let line = |text: &str, max: usize| clean_chat_text(text).split(['\n', '\t']).collect::<Vec<_>>().join(" ").trim().chars().take(max).collect::<String>();
        let plain = |segment: &str| !matches!(segment, "" | "." | "..") && !segment.contains('\\');
        let (folder, name, title) = (line(&self.folder, MAX_FOLDER_CHARS), line(&self.name, MAX_FILE_NAME_CHARS), line(&self.title, MAX_TITLE_CHARS));
        let in_place = (folder.is_empty() || folder.split('/').all(plain)) && plain(&name) && !name.contains('/');
        let title = if is_blank(&title) { name.clone() } else { title };
        (valid_document_id(&self.id) && in_place && !is_blank(&name)).then_some(DocumentRef { id: self.id, title, folder, name, kind: self.kind })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DocumentKind {
    Markdown,
    Html,
    #[serde(other)]
    Other,
}

/// One task of the list. `id` and `parent` are ids the host made for this share, never the ones of its store.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskRef {
    pub id: String,
    /// The task of this list it is under. Absent at the top.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    pub title: String,
    pub state: TaskState,
    /// The title of the epic above a task at the top, when that epic is not in the list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub epic: Option<String>,
}

impl TaskRef {
    /// The entry as both sides keep it: one clean line per title, cut to its limit. None for an id no host makes.
    pub fn cleaned(self) -> Option<TaskRef> {
        let line = |text: &str| shown_chars(text).collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ").chars().take(MAX_TASK_TITLE_CHARS).collect::<String>();
        let title = Some(line(&self.title)).filter(|title| !is_blank(title)).unwrap_or_else(|| "Untitled".to_owned());
        let epic = self.epic.as_deref().map(line).filter(|epic| !is_blank(epic));
        let valid = valid_task_id(&self.id) && self.parent.as_deref().is_none_or(valid_task_id);
        valid.then_some(TaskRef { id: self.id, parent: self.parent, title, state: self.state, epic })
    }
}

/// The state of a task. A newer host may have one this build does not know; it reads as `Other`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskState {
    Open,
    InProgress,
    Done,
    Cancelled,
    #[serde(other)]
    Other,
}

/// Why a document has no text for the guest.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoDocument {
    TooBig,
    /// An HTML document shows its name only.
    Html,
    /// Deleted, moved, or never a document of this share: the host does not say which.
    Gone,
    Unreadable,
    #[serde(other)]
    Other,
}

/// A comment on a task. The host's store keeps no author, so there is none to send. `at` is in milliseconds since 1970.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskComment {
    pub text: String,
    pub at: u64,
}

/// Who answers the agent's questions and command approvals in a share. A newer host may send a level this build does not know; it reads as `Other`,
/// which a guest treats as `OnlyMe`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommandLevel {
    OnlyMe,
    Editors,
    /// The agent runs in its own mode that never asks. Editors answer what it still asks, such as codex until its turn ends.
    Skip,
    #[serde(other)]
    Other,
}

/// One line of chat as the host keeps and sends it. `from` is the sender's place in the share, and 0 is the host. `name` is the host's cleaned
/// copy of the sender's name, and `at` is the host's clock in milliseconds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatLine {
    pub id: String,
    pub from: u8,
    pub name: String,
    pub text: String,
    pub at: u64,
}

/// One person who is typing. `id` is the guest's place in the share, and 0 is the host. `name` is the host's cleaned copy of the name.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Typist {
    pub id: u8,
    pub name: String,
}

/// A guest's role in a share. `Admin` is a wire name only: no host sets it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Viewer,
    Participant,
    Editor,
    Admin,
    #[serde(other)]
    Other,
}

/// One thing a share holds, which a guest's window has a row for. A newer host may list one this build does not know; it reads as `Other`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SharePart {
    Agent,
    Chat,
    People,
    Documents,
    Tasks,
    /// The diff of the shared session, with its threads.
    Diff,
    #[serde(other)]
    Other,
}

/// One thing a guest may send or do. A newer host may list a capability this build does not know; it reads as `Other`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Can {
    Propose,
    Send,
    Stop,
    Chat,
    Typing,
    /// Answer the agent's questions and command approvals (`GuestMsg::Answer`).
    Answer,
    /// Read the threads on documents. A host without threads does not list it, so its guests show no place for them.
    ReadThreads,
    /// Start threads on documents, reply, edit and delete its own comments, and resolve and reopen the threads it started.
    Comment,
    /// Send the open threads of a document to the agent.
    SendThreads,
    #[serde(other)]
    Other,
}

impl HostMsg {
    /// Reads a frame on the guest side. A message type this build does not know comes back as `None`, so a newer host
    /// can add one; a known type that does not decode is an error.
    pub fn from_frame(frame: Value) -> Result<Option<HostMsg>, serde_json::Error> {
        let known = frame.get("type").and_then(Value::as_str).is_some_and(|t| HOST_MSG_TYPES.contains(&t));
        match serde_json::from_value(frame) {
            Ok(msg) => Ok(Some(msg)),
            Err(_) if !known => Ok(None),
            Err(e) => Err(e),
        }
    }
}

const HOST_MSG_TYPES: [&str; 27] = [
    "welcome",
    "denied",
    "snapshot",
    "row",
    "status",
    "guests",
    "proposal",
    "ended",
    "ends",
    "image",
    "role",
    "typing",
    "chat",
    "chat_history",
    "about",
    "documents",
    "document",
    "tasks",
    "task",
    "level",
    "answered",
    "threads",
    "thread_changed",
    "thread_gone",
    "thread_answer",
    "diff_files",
    "diff_file",
];

/// One transcript entry, as a guest may see it: no attachments, file paths of the host's own or session facts. An image goes as a
/// `RowImage` here and its bytes follow in a `HostMsg::Image`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Row {
    pub id: String,
    pub kind: RowKind,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<RowTool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event: Option<RowEvent>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub streaming: bool,
    /// The tool call of the subagent that wrote this row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<RowImage>,
    /// The guest who sent a user row, when the host vouches for it; the row's text is then the guest's words alone. An older host never
    /// sends it, and an older guest ignores it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<RowFrom>,
}

/// The sender of a user row: a guest, by its name as the host shows it, and its id when it sent the row through this share. A guest of an
/// earlier share has no id here: ids start at 1 again in every share, so that guest's id would name someone else in this one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RowFrom {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guest: Option<GuestId>,
    pub name: String,
}

/// The most images one row lists. The host cuts a longer list and a guest ignores the rest, so a row cannot make a guest hold
/// without limit.
pub const MAX_ROW_IMAGES: usize = 32;

/// An image a row shows. `note` is set when the host knows it will not send the image, and says why.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RowImage {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub media_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RowKind {
    User,
    Assistant,
    Thinking,
    Tool,
    Notice,
    Event,
    #[serde(other)]
    Other,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RowTool {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    pub input: Value,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub output: String,
    pub status: RowToolStatus,
    /// The call that made this one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nested_in: Option<String>,
    /// The share's id for this ask while it is `Asking`: what a guest answers with. It is never the agent's own request id, which numbers the
    /// host's process. Absent once it is settled, and from an older host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ask: Option<String>,
    /// A guest may deny this ask but not allow it: a part of it was cut to fit the wire, so no guest read it whole, or the agent keeps it for the
    /// host (a plan's end, a mode switch, a standing rule).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub host_only: bool,
    /// Why the agent asks, in its own words, while it is `Asking` (codex's `reason`), as `clean_ask_reason` keeps it. Absent from an agent that
    /// gives none and from an older host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Who answered it, once settled: a guest by its place in this share, or a name with no place (the host, or someone on another share of the
    /// conversation, who reads as a neutral name). Absent from an older host and while nobody answered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<RowFrom>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RowToolStatus {
    Running,
    Asking,
    Done,
    Failed,
    Denied,
    Lost,
    #[serde(other)]
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RowEvent {
    pub kind: String,
    pub summary: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub failed: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    pub working: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Presence {
    pub id: GuestId,
    pub name: String,
    pub connected: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Proposal {
    pub id: String,
    pub author: GuestId,
    pub author_name: String,
    pub text: String,
    /// When the host got it, ms since the Unix epoch.
    pub at: u64,
    pub state: ProposalState,
    /// The id of the `Row` an approved proposal became, when the host knows it. A guest that sees the row can match it to the proposal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub row: Option<String>,
    /// Why an approved proposal never reached the agent, in words fit for the author's screen. Sent to the author only. An older guest ignores it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_sent: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProposalState {
    Waiting,
    Approved,
    Rejected,
    Withdrawn,
    /// It never was sent: the guest left, was turned away or broke the protocol while it waited, the share ended, or the host refused it on
    /// arrival (over the limit or a repeated id).
    Dropped,
    #[serde(other)]
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EndReason {
    Stopped,
    Expired,
    ConversationClosed,
    SharingOff,
    HostShutdown,
    HostUnreachable,
    Removed,
    #[serde(other)]
    Other,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// Each message at its limits, of the characters JSON writes longest: a control character takes six bytes for one, and a share id is
    /// counted in characters, of which none takes more than six.
    #[test]
    fn every_honest_guest_frame_fits_the_guest_limit() {
        let control = |bytes: usize| format!("x{}", "\u{1}".repeat(bytes - 1));
        let id = "i".repeat(MAX_PROPOSAL_ID_CHARS);
        let honest = [
            GuestMsg::Hello { version: PROTOCOL_VERSION, share: Some(control(MAX_SHARE_ID_CHARS)) },
            GuestMsg::Propose { id: id.clone(), text: control(MAX_PROPOSAL_BYTES) },
            GuestMsg::Withdraw { id: id.clone() },
            GuestMsg::Typing { on: false },
            GuestMsg::Chat { id: id.clone(), text: control(MAX_CHAT_BYTES) },
            GuestMsg::Stop,
            GuestMsg::OpenDocument { id: "d".repeat(MAX_DOCUMENT_ID_CHARS) },
            GuestMsg::CloseDocument { id: "d".repeat(MAX_DOCUMENT_ID_CHARS) },
            GuestMsg::StartThread { req: id.clone(), document: "d".repeat(MAX_DOCUMENT_ID_CHARS), quote: "\u{1F600}".repeat(MAX_QUOTE_CHARS), line: u32::MAX, text: control(MAX_THREAD_TEXT_BYTES) },
            GuestMsg::EditComment { req: id.clone(), thread: id.clone(), comment: id.clone(), text: control(MAX_THREAD_TEXT_BYTES) },
            GuestMsg::OpenDiffFiles { ids: vec!["d".repeat(MAX_DOCUMENT_ID_CHARS); MAX_DIFF_ASK] },
            GuestMsg::StartDiffThread {
                req: id.clone(),
                file: "d".repeat(MAX_DOCUMENT_ID_CHARS),
                version: "a".repeat(64),
                start: DiffPoint { side: DiffSide::Old, line: u32::MAX },
                end: DiffPoint { side: DiffSide::New, line: u32::MAX },
                text: control(MAX_THREAD_TEXT_BYTES),
            },
            GuestMsg::SendDiffThreads { req: id, seen: u64::MAX },
            GuestMsg::Leave,
            widest_answer(),
        ];
        let sizes: Vec<usize> = honest.iter().map(|msg| serde_json::to_vec(msg).unwrap().len()).collect();
        assert!(honest.iter().all(|msg| msg.validate().is_ok()));
        let largest = *sizes.iter().max().unwrap();
        assert!(largest == sizes[8] || largest == sizes[sizes.len() - 1], "a comment on the longest quote or an answer is the largest: {sizes:?}");
        assert!(largest > 48 * 1024 && largest <= MAX_GUEST_FRAME as usize, "{sizes:?}");
    }

    #[test]
    fn a_guest_message_outside_the_limits_fails_validation() {
        assert_eq!(GuestMsg::Hello { version: PROTOCOL_VERSION, share: None }.validate(), Ok(()));
        assert_eq!(GuestMsg::Hello { version: 2, share: None }.validate(), Err(WireError::Version(2)));
        assert_eq!(GuestMsg::Hello { version: PROTOCOL_VERSION, share: Some("sh-1".into()) }.validate(), Ok(()));
        assert_eq!(GuestMsg::Hello { version: PROTOCOL_VERSION, share: Some(" ".into()) }.validate(), Err(WireError::ShareId));
        assert_eq!(GuestMsg::Hello { version: PROTOCOL_VERSION, share: Some("x".repeat(65)) }.validate(), Err(WireError::ShareId));
        let propose = |id: &str, text: &str| GuestMsg::Propose { id: id.into(), text: text.into() };
        assert_eq!(propose("p1", "hi").validate(), Ok(()));
        assert_eq!(propose("", "hi").validate(), Err(WireError::ProposalId));
        assert_eq!(propose("p1", "  ").validate(), Err(WireError::Text));
        for hidden in ["\u{200b}", "\u{3164}", "\u{2800}", "\u{115f}\u{1160}", "\u{ffa0}", " \u{202e}\u{feff}\n", "\u{e0041}"] {
            assert_eq!(propose("p1", hidden).validate(), Err(WireError::Text), "{hidden:?}");
        }
        assert_eq!(propose("p1", "\u{200b}hi").validate(), Ok(()));
        for id in ["a b", "p\u{202e}1", "p/1", "p\n", "pé"] {
            assert_eq!(propose(id, "hi").validate(), Err(WireError::ProposalId), "{id:?}");
            assert_eq!(GuestMsg::Withdraw { id: id.into() }.validate(), Err(WireError::ProposalId), "{id:?}");
        }
        assert_eq!(propose("pr-A_9", "hi").validate(), Ok(()));
        assert_eq!(propose("p1", &"x".repeat(MAX_PROPOSAL_BYTES + 1)).validate(), Err(WireError::Text));
        assert_eq!(GuestMsg::Withdraw { id: "x".repeat(65) }.validate(), Err(WireError::ProposalId));
    }

    #[test]
    fn a_name_that_could_restyle_the_allow_prompt_is_refused() {
        assert_eq!(clean_name("  Alex Kim "), Some("Alex Kim".into()));
        assert_eq!(clean_name("Zoë Ångström"), Some("Zoë Ångström".into()));
        assert_eq!(clean_name(" "), None);
        assert_eq!(clean_name(&"a".repeat(65)), None);
        assert_eq!(clean_name("Alex\nWords: lemon-orbit"), None);
        assert_eq!(clean_name("Alex\u{1b}[31m"), None);
        assert_eq!(clean_name("\u{202E}xelA"), None);
        assert_eq!(clean_name("Alex\u{2066}"), None);
        for blank in ["\u{3164}", "\u{2800}\u{2800}", "\u{200b}", " \u{ad} \u{ffa0}"] {
            assert_eq!(clean_name(blank), None, "{blank:?} shows the host no name");
        }
        assert_eq!(clean_name("\u{1f469}\u{200d}\u{1f4bb}"), Some("\u{1f469}\u{200d}\u{1f4bb}".into()), "a joiner inside an emoji is fine");
    }

    #[test]
    fn the_host_refuses_unknown_guest_messages_and_fields() {
        assert!(serde_json::from_value::<GuestMsg>(json!({"type": "hello", "version": 1, "name": "Alex"})).is_err());
        assert!(serde_json::from_value::<GuestMsg>(json!({"type": "approve", "id": "p1"})).is_err());
        assert!(serde_json::from_value::<GuestMsg>(json!({"type": "propose", "id": "p1", "text": "hi", "shell": true})).is_err());
    }

    #[test]
    fn the_share_id_rides_the_welcome_and_a_redial_hello_and_a_first_hello_stays_as_it_was() {
        let first = serde_json::to_value(GuestMsg::Hello { version: PROTOCOL_VERSION, share: None }).unwrap();
        assert_eq!(first, json!({"type": "hello", "version": PROTOCOL_VERSION}), "a first hello has no share field");
        let again = GuestMsg::Hello { version: PROTOCOL_VERSION, share: Some("sh-1".into()) };
        let frame = serde_json::to_value(&again).unwrap();
        assert_eq!(frame, json!({"type": "hello", "version": PROTOCOL_VERSION, "share": "sh-1"}));
        assert_eq!(serde_json::from_value::<GuestMsg>(frame).unwrap(), again);
        assert_eq!(serde_json::from_value::<GuestMsg>(first).unwrap(), GuestMsg::Hello { version: PROTOCOL_VERSION, share: None });

        let welcome =
            HostMsg::Welcome { version: PROTOCOL_VERSION, host: "h".into(), agent: "claude".into(), ends_at: None, you: GuestId(2), share: "sh-1".into(), role: None, can: Vec::new(), level: None };
        assert_eq!(HostMsg::from_frame(serde_json::to_value(&welcome).unwrap()).unwrap(), Some(welcome));
        let old = json!({"type": "welcome", "version": PROTOCOL_VERSION, "host": "h", "agent": "claude", "ends_at": null, "you": 2});
        assert!(matches!(HostMsg::from_frame(old).unwrap(), Some(HostMsg::Welcome { share, .. }) if share.is_empty()), "a host that sends no share still decodes");
    }

    #[test]
    fn a_new_end_time_is_a_known_frame_that_an_older_guest_would_skip_as_unknown() {
        let ends = HostMsg::Ends { ends_at: 5 };
        let frame = serde_json::to_value(&ends).unwrap();
        assert_eq!(frame, json!({"type": "ends", "ends_at": 5}));
        assert_eq!(HostMsg::from_frame(frame).unwrap(), Some(ends));
        assert!(HostMsg::from_frame(json!({"type": "ends"})).is_err(), "a known type that does not decode is an error");
    }

    #[test]
    fn a_row_with_images_round_trips_and_an_older_row_decodes_with_none() {
        let row = Row {
            id: "u1".into(),
            kind: RowKind::User,
            text: String::new(),
            tool: None,
            event: None,
            streaming: false,
            parent: None,
            images: vec![
                RowImage { id: "img-1".into(), name: "shot.png".into(), media_type: "image/png".into(), note: None },
                RowImage { id: "img-2".into(), name: "gone.png".into(), media_type: String::new(), note: Some("Image not available".into()) },
            ],
            from: None,
        };
        let frame = serde_json::to_value(HostMsg::Row { row: row.clone() }).unwrap();
        assert_eq!(frame["row"]["images"][1], json!({"id": "img-2", "name": "gone.png", "media_type": "", "note": "Image not available"}));
        assert_eq!(frame["row"]["images"][0], json!({"id": "img-1", "name": "shot.png", "media_type": "image/png"}));
        assert_eq!(HostMsg::from_frame(frame).unwrap(), Some(HostMsg::Row { row }));

        let plain = serde_json::to_value(HostMsg::Row {
            row: Row {
                images: Vec::new(),
                ..match HostMsg::from_frame(json!({"type": "row", "row": {"id": "a", "kind": "assistant"}})).unwrap() {
                    Some(HostMsg::Row { row }) => row,
                    other => panic!("{other:?}"),
                }
            },
        })
        .unwrap();
        assert_eq!(plain, json!({"type": "row", "row": {"id": "a", "kind": "assistant"}}), "a row with no images has no images field");
    }

    #[test]
    fn a_user_row_names_its_guest_and_a_row_from_an_older_host_has_no_sender() {
        let frame = json!({"type": "row", "row": {"id": "u1", "kind": "user", "text": "hi", "from": {"guest": 2, "name": "Alex"}}});
        let Some(HostMsg::Row { row }) = HostMsg::from_frame(frame.clone()).unwrap() else { panic!("a row") };
        assert_eq!(row.from, Some(RowFrom { guest: Some(GuestId(2)), name: "Alex".into() }));
        assert_eq!(serde_json::to_value(HostMsg::Row { row }).unwrap(), frame);
        let older = HostMsg::from_frame(json!({"type": "row", "row": {"id": "u1", "kind": "user", "text": "hi"}})).unwrap();
        assert!(matches!(older, Some(HostMsg::Row { row }) if row.from.is_none()));
    }

    #[test]
    fn an_image_frame_is_known_to_this_build_and_an_older_guest_skips_it_as_unknown() {
        let image = HostMsg::Image { id: "img-1".into(), media_type: "image/png".into(), data: "AAAA".into(), note: None };
        let frame = serde_json::to_value(&image).unwrap();
        assert_eq!(frame, json!({"type": "image", "id": "img-1", "media_type": "image/png", "data": "AAAA"}));
        assert_eq!(HostMsg::from_frame(frame).unwrap(), Some(image));
        let note = HostMsg::Image { id: "img-1".into(), media_type: String::new(), data: String::new(), note: Some("Image not shared: too large".into()) };
        assert_eq!(HostMsg::from_frame(serde_json::to_value(&note).unwrap()).unwrap(), Some(note));
        assert!(HostMsg::from_frame(json!({"type": "image"})).is_err(), "a known type without its id is an error");
        assert!(HOST_MSG_TYPES.contains(&"image"));
    }

    #[test]
    fn a_welcome_without_a_role_is_a_participant() {
        let old = json!({"type": "welcome", "version": PROTOCOL_VERSION, "host": "h", "agent": "claude", "ends_at": null, "you": 2});
        assert!(matches!(HostMsg::from_frame(old).unwrap(), Some(HostMsg::Welcome { role: None, can, .. }) if can.is_empty()));
        let plain =
            HostMsg::Welcome { version: PROTOCOL_VERSION, host: "h".into(), agent: "claude".into(), ends_at: None, you: GuestId(2), share: String::new(), role: None, can: Vec::new(), level: None };
        let frame = serde_json::to_value(&plain).unwrap();
        assert!(frame.get("role").is_none() && frame.get("can").is_none(), "{frame}");
    }

    #[test]
    fn a_role_and_what_it_can_do_round_trip_and_an_unknown_word_reads_as_other() {
        let welcome = HostMsg::Welcome {
            version: PROTOCOL_VERSION,
            host: "h".into(),
            agent: "claude".into(),
            ends_at: None,
            you: GuestId(2),
            share: String::new(),
            role: Some(Role::Viewer),
            can: vec![Can::Propose],
            level: None,
        };
        assert_eq!(HostMsg::from_frame(serde_json::to_value(&welcome).unwrap()).unwrap(), Some(welcome));
        let newer = json!({"type": "welcome", "version": PROTOCOL_VERSION, "host": "h", "agent": "claude", "ends_at": null, "you": 2, "role": "moderator", "can": ["propose", "dance"]});
        assert!(matches!(HostMsg::from_frame(newer).unwrap(), Some(HostMsg::Welcome { role: Some(Role::Other), can, .. }) if can == [Can::Propose, Can::Other]));
        let frame = json!({"type": "role", "role": "viewer", "can": [], "by": "Priya"});
        assert_eq!(HostMsg::from_frame(frame).unwrap(), Some(HostMsg::Role { role: Role::Viewer, can: Vec::new(), by: "Priya".into() }));
        assert!(HOST_MSG_TYPES.contains(&"role"));
        assert!(HostMsg::from_frame(json!({"type": "role"})).is_err(), "a known type without its role is an error");
    }

    #[test]
    fn typing_frames_round_trip_and_a_typing_frame_without_who_is_an_error() {
        let host = HostMsg::Typing { who: vec![Typist { id: 0, name: "Priya".into() }, Typist { id: 2, name: "Alex".into() }] };
        let frame = serde_json::to_value(&host).unwrap();
        assert_eq!(frame, json!({"type": "typing", "who": [{"id": 0, "name": "Priya"}, {"id": 2, "name": "Alex"}]}));
        assert_eq!(HostMsg::from_frame(frame).unwrap(), Some(host));
        assert_eq!(HostMsg::from_frame(json!({"type": "typing", "who": []})).unwrap(), Some(HostMsg::Typing { who: Vec::new() }));
        assert!(HOST_MSG_TYPES.contains(&"typing"));
        assert!(HostMsg::from_frame(json!({"type": "typing"})).is_err(), "a known type without its list is an error");

        let guest = GuestMsg::Typing { on: true };
        let frame = serde_json::to_value(&guest).unwrap();
        assert_eq!(frame, json!({"type": "typing", "on": true}));
        assert_eq!(serde_json::from_value::<GuestMsg>(frame).unwrap(), guest);
        assert!(guest.validate().is_ok() && GuestMsg::Typing { on: false }.validate().is_ok(), "a typing frame carries nothing to check");
        assert!(serde_json::from_value::<GuestMsg>(json!({"type": "typing", "on": true, "extra": 1})).is_err(), "a guest frame still takes no unknown field");
    }

    #[test]
    fn a_stop_frame_round_trips_and_carries_nothing_to_check() {
        let frame = serde_json::to_value(GuestMsg::Stop).unwrap();
        assert_eq!(frame, json!({"type": "stop"}));
        assert_eq!(serde_json::from_value::<GuestMsg>(frame).unwrap(), GuestMsg::Stop);
        assert!(GuestMsg::Stop.validate().is_ok());
    }

    #[test]
    fn chat_frames_round_trip_and_a_chat_frame_without_a_line_is_an_error() {
        let line = ChatLine { id: "c-1".into(), from: 2, name: "Alex".into(), text: "hi".into(), at: 7 };
        let host = HostMsg::Chat { line: line.clone() };
        let frame = serde_json::to_value(&host).unwrap();
        assert_eq!(frame, json!({"type": "chat", "line": {"id": "c-1", "from": 2, "name": "Alex", "text": "hi", "at": 7}}));
        assert_eq!(HostMsg::from_frame(frame).unwrap(), Some(host));
        assert!(HOST_MSG_TYPES.contains(&"chat"));
        assert!(HostMsg::from_frame(json!({"type": "chat"})).is_err(), "a known type without its line is an error");

        let guest = GuestMsg::Chat { id: "c-1".into(), text: "hi".into() };
        let frame = serde_json::to_value(&guest).unwrap();
        assert_eq!(frame, json!({"type": "chat", "id": "c-1", "text": "hi"}));
        assert_eq!(serde_json::from_value::<GuestMsg>(frame).unwrap(), guest);
        assert!(guest.validate().is_ok());
    }

    #[test]
    fn the_earlier_chat_and_what_the_share_is_round_trip_and_an_older_guest_skips_them() {
        let line = ChatLine { id: "c-1".into(), from: 2, name: "Alex".into(), text: "hi".into(), at: 7 };
        let history = HostMsg::ChatHistory { lines: vec![line] };
        let frame = serde_json::to_value(&history).unwrap();
        assert_eq!(frame, json!({"type": "chat_history", "lines": [{"id": "c-1", "from": 2, "name": "Alex", "text": "hi", "at": 7}]}));
        assert_eq!(HostMsg::from_frame(frame).unwrap(), Some(history));

        let about = HostMsg::About { session: "address-form".into(), parts: vec![SharePart::Agent, SharePart::Chat, SharePart::People] };
        let frame = serde_json::to_value(&about).unwrap();
        assert_eq!(frame, json!({"type": "about", "session": "address-form", "parts": ["agent", "chat", "people"]}));
        assert_eq!(HostMsg::from_frame(frame).unwrap(), Some(about));
        let newer = json!({"type": "about", "session": "x", "parts": ["agent", "whiteboard"], "extra": 1});
        assert_eq!(HostMsg::from_frame(newer).unwrap(), Some(HostMsg::About { session: "x".into(), parts: vec![SharePart::Agent, SharePart::Other] }));

        // What v0.1.355 knows. It reads any other type as a frame to skip, which `from_frame` still does.
        let before = ["welcome", "denied", "snapshot", "row", "status", "guests", "proposal", "ended", "ends", "image", "role", "typing", "chat"];
        assert!(
            HOST_MSG_TYPES[..before.len()] == before
                && HOST_MSG_TYPES[before.len()..]
                    == ["chat_history", "about", "documents", "document", "tasks", "task", "level", "answered", "threads", "thread_changed", "thread_gone", "thread_answer", "diff_files", "diff_file"],
            "all are new types, so an older guest skips them"
        );
        assert_eq!(HostMsg::from_frame(json!({"type": "from_a_newer_host", "lines": []})).unwrap(), None);
    }

    #[test]
    fn a_document_is_asked_for_by_an_id_that_cannot_read_as_a_path() {
        let open = GuestMsg::OpenDocument { id: "d-1a2b3c4d".into() };
        let sent = json!({"type": "open_document", "id": "d-1a2b3c4d"});
        assert_eq!(serde_json::to_value(&open).unwrap(), sent);
        assert_eq!(serde_json::from_value::<GuestMsg>(sent).unwrap(), open);
        assert!(open.validate().is_ok());
        for id in ["", "plans/a.md", "../a", "a.md", "C:\\a", "a\0", "\u{202e}d", &"d".repeat(MAX_DOCUMENT_ID_CHARS + 1)] {
            assert_eq!(GuestMsg::OpenDocument { id: id.into() }.validate(), Err(WireError::DocumentId), "{id:?}");
            assert_eq!(GuestMsg::CloseDocument { id: id.into() }.validate(), Err(WireError::DocumentId), "{id:?}");
        }
        assert!(serde_json::from_value::<GuestMsg>(json!({"type": "open_document", "id": "d-1", "path": "plans/a.md"})).is_err());
    }

    #[test]
    fn document_frames_round_trip_and_a_newer_hosts_words_read_as_other() {
        let listed = DocumentRef { id: "d-1".into(), title: "Plan A".into(), folder: "plans".into(), name: "a.md".into(), kind: DocumentKind::Markdown };
        let list = HostMsg::Documents { from: 0, total: 1, documents: vec![listed], left_out: 0 };
        let text = HostMsg::Document { id: "d-1".into(), text: "# Plan A".into(), why: None };
        let gone = HostMsg::Document { id: "d-1".into(), text: String::new(), why: Some(NoDocument::Gone) };
        for msg in [list, text, gone] {
            assert_eq!(HostMsg::from_frame(serde_json::to_value(&msg).unwrap()).unwrap(), Some(msg));
        }
        let newer = json!({"type": "document", "id": "d-1", "why": "archived", "extra": 1});
        assert_eq!(HostMsg::from_frame(newer).unwrap(), Some(HostMsg::Document { id: "d-1".into(), text: String::new(), why: Some(NoDocument::Other) }));
        let newer = json!({"type": "documents", "from": 0, "total": 1, "documents": [{"id": "d-1", "title": "T", "name": "t.canvas", "kind": "canvas"}]});
        assert!(matches!(HostMsg::from_frame(newer).unwrap(), Some(HostMsg::Documents { documents, .. }) if documents[0].kind == DocumentKind::Other));
    }

    #[test]
    fn a_listed_document_is_cleaned_and_one_that_points_elsewhere_is_dropped() {
        let entry = |folder: &str, name: &str, title: &str| DocumentRef { id: "d-1".into(), title: title.into(), folder: folder.into(), name: name.into(), kind: DocumentKind::Markdown }.cleaned();
        let kept = entry("plans/old", "a.md", "Plan\n\u{202e}A").unwrap();
        assert_eq!((kept.folder.as_str(), kept.name.as_str(), kept.title.as_str()), ("plans/old", "a.md", "Plan A"));
        assert_eq!(entry("", "a.md", "\u{200b}").unwrap().title, "a.md", "a title that shows nothing gives way to the name");
        for (folder, name) in [("..", "a.md"), ("/etc", "a.md"), ("a//b", "a.md"), ("a\\b", "a.md"), ("", "../a.md"), ("", ".."), ("", ""), ("", "\u{200b}")] {
            assert_eq!(entry(folder, name, "T"), None, "{folder:?} {name:?}");
        }
        assert_eq!(entry("", &"n".repeat(400), &"t".repeat(400)).map(|d| (d.name.len(), d.title.len())), Some((255, 200)));
    }

    #[test]
    fn task_frames_round_trip_and_a_newer_hosts_words_read_as_other() {
        let top = TaskRef { id: "k-1".into(), parent: None, title: "Address form".into(), state: TaskState::InProgress, epic: Some("Checkout".into()) };
        let under = TaskRef { id: "k-2".into(), parent: Some("k-1".into()), title: "Fields".into(), state: TaskState::Done, epic: None };
        let list = HostMsg::Tasks { tasks: vec![top, under], left_out: 0 };
        let frame = serde_json::to_value(&list).unwrap();
        assert_eq!(
            frame,
            json!({"type": "tasks", "left_out": 0, "tasks": [
                {"id": "k-1", "title": "Address form", "state": "in_progress", "epic": "Checkout"},
                {"id": "k-2", "parent": "k-1", "title": "Fields", "state": "done"},
            ]})
        );
        let text = HostMsg::Task { id: "k-1".into(), text: "Words".into(), comments: vec![TaskComment { text: "hi".into(), at: 7 }], earlier: 3, cut: true };
        for msg in [list, text] {
            assert_eq!(HostMsg::from_frame(serde_json::to_value(&msg).unwrap()).unwrap(), Some(msg));
        }
        let newer = json!({"type": "tasks", "tasks": [{"id": "k-1", "title": "T", "state": "in_review", "owner": "Sam"}]});
        assert!(matches!(HostMsg::from_frame(newer).unwrap(), Some(HostMsg::Tasks { tasks, left_out: 0 }) if tasks[0].state == TaskState::Other));
        assert_eq!(serde_json::from_value::<SharePart>(json!("tasks")).unwrap(), SharePart::Tasks);
    }

    fn thread() -> Thread {
        let sam = ThreadAuthor { guest: Some(GuestId(2)), name: "Sam".into(), agent: false };
        let head = ThreadHead { id: "k3f9".into(), revision: 7, quote: "the fields".into(), line: 9, outdated: false, by: sam.clone(), resolved_by: None, sent: false, span: None };
        Thread { head, comments: vec![ThreadComment { id: "c1".into(), by: sam, text: "Same order?".into(), at: 5, edited: false, deleted: false }] }
    }

    #[test]
    fn thread_frames_round_trip_and_a_newer_hosts_words_read_as_other() {
        let Thread { head, comments } = thread();
        let sam = json!({"guest": 2, "name": "Sam", "agent": false});
        let list = HostMsg::Threads { document: "d-1".into(), revision: 7, from: 0, total: 1, threads: vec![thread()] };
        assert_eq!(
            serde_json::to_value(&list).unwrap(),
            json!({"type": "threads", "document": "d-1", "revision": 7, "from": 0, "total": 1, "threads": [{
                "head": {"id": "k3f9", "revision": 7, "quote": "the fields", "line": 9, "outdated": false, "by": sam, "sent": false},
                "comments": [{"id": "c1", "by": sam, "text": "Same order?", "at": 5, "edited": false, "deleted": false}],
            }]})
        );
        let changed = HostMsg::ThreadChanged { document: "d-1".into(), head: head.clone(), comment: Some(comments[0].clone()) };
        let resolved =
            HostMsg::ThreadChanged { document: "d-1".into(), head: ThreadHead { resolved_by: Some(ThreadAuthor { guest: None, name: "claude".into(), agent: true }), ..head }, comment: None };
        let gone = HostMsg::ThreadGone { document: "d-1".into(), thread: "k3f9".into() };
        let answer = HostMsg::ThreadAnswer { req: "r1".into(), waiting: false, why: Some(ThreadRefused::Gone) };
        for msg in [list, changed, resolved, gone, answer] {
            assert_eq!(HostMsg::from_frame(serde_json::to_value(&msg).unwrap()).unwrap(), Some(msg));
        }
        let newer = json!({"type": "thread_answer", "req": "r1", "why": "on_holiday", "extra": 1});
        assert_eq!(HostMsg::from_frame(newer).unwrap(), Some(HostMsg::ThreadAnswer { req: "r1".into(), waiting: false, why: Some(ThreadRefused::Other) }));
        assert_eq!(serde_json::from_value::<Vec<Can>>(json!(["comment", "send_threads"])).unwrap(), [Can::Comment, Can::SendThreads]);
    }

    #[test]
    fn a_guests_thread_frame_names_no_author_and_its_ids_are_checked() {
        let (req, document, thread, comment, text) = ("r1", "d-1", "k3f9", "c1", "hi");
        let frames = [
            json!({"type": "start_thread", "req": req, "document": document, "quote": "q", "line": 9, "text": text}),
            json!({"type": "reply", "req": req, "thread": thread, "text": text}),
            json!({"type": "edit_comment", "req": req, "thread": thread, "comment": comment, "text": text}),
            json!({"type": "delete_comment", "req": req, "thread": thread, "comment": comment}),
            json!({"type": "resolve_thread", "req": req, "thread": thread, "resolved": true}),
            json!({"type": "send_threads", "req": req, "document": document, "seen": 7}),
        ];
        for frame in frames {
            let msg: GuestMsg = serde_json::from_value(frame.clone()).unwrap();
            assert_eq!(serde_json::to_value(&msg).unwrap(), frame);
            assert_eq!((msg.validate(), msg.thread_request()), (Ok(()), Some(req)), "{frame}");
            for field in ["name", "by", "author", "role", "guest", "path", "agent"] {
                let mut forged = frame.clone();
                forged[field] = json!("Jo");
                assert!(serde_json::from_value::<GuestMsg>(forged).is_err(), "{frame} takes no {field}");
            }
            for id in ["req", "document", "thread", "comment"] {
                for bad in ["", "../a", "a.b", "a b", "\u{202e}a", &"i".repeat(65)] {
                    let mut broken = frame.clone();
                    if broken.get(id).is_some() {
                        broken[id] = json!(bad);
                        assert!(serde_json::from_value::<GuestMsg>(broken).unwrap().validate().is_err(), "{id} {bad:?}");
                    }
                }
            }
        }
        let long = GuestMsg::Reply { req: "r1".into(), thread: "k3f9".into(), text: "x".repeat(MAX_THREAD_TEXT_BYTES + 1) };
        assert_eq!(long.validate(), Ok(()), "a long comment is refused by the host's answer, and the link stays");
    }

    #[test]
    fn a_comment_keeps_its_lines_and_loses_what_hides_words() {
        assert_eq!(clean_comment("a\n\n- b\u{202e}\u{1b}[31m").as_deref(), Some("a\n\n- b[31m"));
        assert_eq!(clean_comment(" \u{200b}\n"), None);
        assert!(clean_comment(&"x".repeat(MAX_THREAD_TEXT_BYTES)).is_some() && clean_comment(&"x".repeat(MAX_THREAD_TEXT_BYTES + 1)).is_none());
    }

    #[test]
    fn the_largest_thread_fits_one_frame() {
        let Thread { mut head, comments } = thread();
        let name = "\u{1F600}".repeat(MAX_NAME_CHARS);
        head.quote = "\u{1F600}".repeat(MAX_QUOTE_CHARS);
        let comment = ThreadComment {
            text: "\"".repeat(MAX_THREAD_BYTES / MAX_THREAD_COMMENTS),
            at: u64::MAX,
            by: ThreadAuthor { name, ..comments[0].by.clone() },
            id: "i".repeat(MAX_PROPOSAL_ID_CHARS),
            ..comments[0].clone()
        };
        let list = HostMsg::Threads {
            document: "d".repeat(MAX_DOCUMENT_ID_CHARS),
            revision: u64::MAX,
            from: MAX_THREADS,
            total: MAX_THREADS,
            threads: vec![Thread { head, comments: vec![comment; MAX_THREAD_COMMENTS] }],
        };
        let bytes = serde_json::to_vec(&list).unwrap().len();
        assert!(bytes < crate::MAX_FRAME as usize, "{bytes} bytes");
    }

    #[test]
    fn a_guest_has_no_frame_that_names_a_task() {
        for kind in ["task", "tasks", "open_task", "close_task"] {
            assert!(serde_json::from_value::<GuestMsg>(json!({"type": kind, "id": "k-1"})).is_err(), "{kind}");
        }
    }

    #[test]
    fn a_listed_task_is_cleaned_and_one_with_an_id_no_host_makes_is_dropped() {
        let entry = |id: &str, parent: Option<&str>, title: &str| {
            TaskRef { id: id.into(), parent: parent.map(Into::into), title: title.into(), state: TaskState::Open, epic: Some("Check\n\u{202e}out".into()) }.cleaned()
        };
        let kept = entry("k-1", Some("k-0"), "Address\n\t \u{202e}form\u{200b}").unwrap();
        assert_eq!((kept.title.as_str(), kept.epic.as_deref()), ("Address form", Some("Check out")));
        assert_eq!(entry("k-1", None, "\u{200b}").unwrap().title, "Untitled");
        assert_eq!(entry("k-1", None, &"t".repeat(400)).unwrap().title.len(), MAX_TASK_TITLE_CHARS);
        for (id, parent) in [("", None), ("a/b", None), ("k-1", Some("../k")), ("k-1", Some(""))] {
            assert_eq!(entry(id, parent, "T"), None, "{id:?} {parent:?}");
        }
    }

    #[test]
    fn a_tasks_text_keeps_its_lines_loses_hidden_marks_and_is_cut_between_characters() {
        let many = "line\n".repeat(MAX_CHAT_BREAKS + 5);
        assert_eq!(clean_task_text(&many, 1000), (many.clone(), false));
        assert_eq!(clean_task_text("a\u{202e}b\u{1b}[31mc\td", 1000), ("ab[31mc\td".to_owned(), false));
        assert_eq!(clean_task_text("\u{1F600}\u{1F600}", 7), ("\u{1F600}".to_owned(), true));
        assert_eq!(clean_task_text("abcd", 4), ("abcd".to_owned(), false));
    }

    #[test]
    fn the_longest_list_of_tasks_fits_one_frame() {
        let id = || "i".repeat(16);
        for wide in ["\u{1F600}", "\"", "\\"] {
            let title = || wide.repeat(MAX_TASK_TITLE_CHARS);
            let task = TaskRef { id: id(), parent: Some(id()), title: title(), state: TaskState::InProgress, epic: Some(title()) };
            let bytes = serde_json::to_vec(&HostMsg::Tasks { tasks: vec![task; MAX_TASKS], left_out: usize::MAX }).unwrap().len();
            assert!(bytes < crate::MAX_FRAME as usize, "{bytes} bytes");
        }
    }

    #[test]
    fn the_longest_chat_history_fits_one_frame() {
        let line = ChatLine { id: "i".repeat(MAX_PROPOSAL_ID_CHARS), from: 255, name: "\u{1F600}".repeat(MAX_NAME_CHARS), text: "\"".repeat(MAX_CHAT_BYTES), at: u64::MAX };
        let bytes = serde_json::to_vec(&HostMsg::ChatHistory { lines: vec![line; 200] }).unwrap().len();
        assert!(bytes < crate::MAX_FRAME as usize, "{bytes} bytes");
    }

    #[test]
    fn a_session_name_is_one_clean_line_of_a_limited_length() {
        assert_eq!(clean_session(" address\n form\u{202e} \u{7}").as_deref(), Some("address form"));
        assert_eq!(clean_session(&"x".repeat(500)).unwrap().chars().count(), MAX_SESSION_CHARS);
        assert_eq!(clean_session(" \u{200b}\n"), None);
    }

    #[test]
    fn a_chat_frame_with_a_blank_or_long_text_or_a_bad_id_is_refused() {
        let chat = |id: &str, text: &str| GuestMsg::Chat { id: id.into(), text: text.into() };
        assert_eq!(chat("c1", "  \n").validate(), Err(WireError::Chat));
        assert_eq!(chat("c1", "").validate(), Err(WireError::Chat));
        assert!(chat("c1", &"x".repeat(MAX_CHAT_BYTES)).validate().is_ok());
        assert_eq!(chat("c1", &"x".repeat(MAX_CHAT_BYTES + 1)).validate(), Err(WireError::Chat));
        assert_eq!(chat("", "hi").validate(), Err(WireError::Chat));
        assert_eq!(chat(&"i".repeat(MAX_PROPOSAL_ID_CHARS + 1), "hi").validate(), Err(WireError::Chat));
        assert_eq!(chat("a b", "hi").validate(), Err(WireError::Chat));
        assert_eq!(chat("a\u{202e}b", "hi").validate(), Err(WireError::Chat));
        assert!(chat("A_z-9", "hi").validate().is_ok());
    }

    #[test]
    fn chat_text_keeps_line_breaks_and_loses_control_direction_and_invisible_marks() {
        assert_eq!(clean_chat_text("a\nb\tc"), "a\nb\tc");
        assert_eq!(clean_chat_text("x\u{1b}[2Jy\r"), "x[2Jy");
        assert_eq!(clean_chat_text("ab\u{202e}cd\u{2066}e\u{200b}f\u{feff}"), "abcdef");
        let many = clean_chat_text(&"x\n".repeat(50));
        assert_eq!(many.matches('\n').count(), MAX_CHAT_BREAKS, "later breaks read as spaces");
    }

    #[test]
    fn the_guest_skips_host_messages_it_does_not_know() {
        assert_eq!(HostMsg::from_frame(json!({"type": "hologram", "who": 1})).unwrap(), None);
        assert_eq!(HostMsg::from_frame(json!({"type": "denied"})).unwrap(), Some(HostMsg::Denied));
        assert!(HostMsg::from_frame(json!({"type": "row"})).is_err());
        let row = HostMsg::from_frame(json!({"type": "row", "row": {"id": "i1", "kind": "hologram"}})).unwrap();
        assert!(matches!(row, Some(HostMsg::Row { row }) if row.kind == RowKind::Other));
    }

    /// An answer at its limits, of the characters JSON writes longest: every question with every pick, and the rest of the bytes in one pick.
    fn widest_answer() -> GuestMsg {
        let control = |bytes: usize| format!("x{}", "\u{1}".repeat(bytes - 1));
        let mut answers = BTreeMap::new();
        for q in 0..MAX_ANSWER_QUESTIONS {
            answers.insert(format!("{q}"), (0..MAX_ANSWER_PICKS).map(|_| "y".to_owned()).collect::<Vec<_>>());
        }
        let used: usize = answers.iter().map(|(q, picks)| q.len() + picks.len()).sum();
        answers.get_mut("0").unwrap()[0] = control(MAX_PROPOSAL_BYTES - used + 1);
        GuestMsg::Answer { ask: "a".repeat(MAX_PROPOSAL_ID_CHARS), allow: true, answers, message: None }
    }

    fn answer(ask: &str, answers: &[(&str, &[&str])], message: Option<&str>) -> GuestMsg {
        GuestMsg::Answer {
            ask: ask.into(),
            allow: true,
            answers: answers.iter().map(|(q, picks)| ((*q).to_owned(), picks.iter().map(|p| (*p).to_owned()).collect())).collect(),
            message: message.map(str::to_owned),
        }
    }

    #[test]
    fn an_answer_round_trips_and_a_plain_allow_carries_no_answers_or_message() {
        let plain = GuestMsg::Answer { ask: "a1".into(), allow: false, answers: BTreeMap::new(), message: None };
        let frame = serde_json::to_value(&plain).unwrap();
        assert_eq!(frame, json!({"type": "answer", "ask": "a1", "allow": false}));
        assert_eq!(serde_json::from_value::<GuestMsg>(frame).unwrap(), plain);
        let picked = answer("a1", &[("Which database?", &["Postgres"])], Some("not that one"));
        assert_eq!(serde_json::from_value::<GuestMsg>(serde_json::to_value(&picked).unwrap()).unwrap(), picked);
    }

    #[test]
    fn an_answer_frame_carries_no_mode_level_or_rule_and_a_host_refuses_one_that_tries() {
        for extra in [json!({"mode": "bypassPermissions"}), json!({"level": "skip"}), json!({"updated_permissions": []}), json!({"request": "7"})] {
            let mut frame = json!({"type": "answer", "ask": "a1", "allow": true});
            frame.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            assert!(serde_json::from_value::<GuestMsg>(frame.clone()).is_err(), "{frame}");
        }
        assert!(serde_json::from_value::<GuestMsg>(json!({"type": "level", "level": "skip"})).is_err(), "no guest frame sets a level");
        assert!(serde_json::from_value::<GuestMsg>(json!({"type": "answer", "allow": true})).is_err(), "an answer names its ask");
    }

    #[test]
    fn an_answer_outside_the_limits_fails_validation() {
        assert_eq!(answer("a1", &[], None).validate(), Ok(()));
        assert_eq!(answer("a1", &[("q", &["Yes"])], Some("why")).validate(), Ok(()));
        assert!(widest_answer().validate().is_ok());
        for bad_ask in ["", "a b", "a/1", "a\u{202e}", &"a".repeat(MAX_PROPOSAL_ID_CHARS + 1)] {
            assert_eq!(answer(bad_ask, &[], None).validate(), Err(WireError::Answer), "{bad_ask:?}");
        }
        let many: Vec<(String, Vec<String>)> = (0..=MAX_ANSWER_QUESTIONS).map(|q| (format!("q{q}"), vec!["y".to_owned()])).collect();
        let many = GuestMsg::Answer { ask: "a1".into(), allow: true, answers: many.into_iter().collect(), message: None };
        assert_eq!(many.validate(), Err(WireError::Answer), "too many questions");
        let picks = vec!["y"; MAX_ANSWER_PICKS + 1];
        assert_eq!(answer("a1", &[("q", &picks)], None).validate(), Err(WireError::Answer), "too many picks");
        assert_eq!(answer("a1", &[("q", &[])], None).validate(), Err(WireError::Answer), "a question with no pick");
        assert_eq!(answer("a1", &[("q", &["\u{200b}"])], None).validate(), Err(WireError::Answer), "a blank pick");
        assert_eq!(answer("a1", &[(" ", &["y"])], None).validate(), Err(WireError::Answer), "a blank question");
        assert_eq!(answer("a1", &[], Some("  ")).validate(), Err(WireError::Answer), "a blank message");
        let half = "x".repeat(MAX_PROPOSAL_BYTES / 2);
        assert_eq!(answer("a1", &[("q", &[half.as_str()])], Some(&half)).validate(), Err(WireError::Answer), "over the bytes with the question");
        assert_eq!(answer("a1", &[], Some(&"x".repeat(MAX_PROPOSAL_BYTES))).validate(), Ok(()));
        assert_eq!(answer("a1", &[], Some(&"x".repeat(MAX_PROPOSAL_BYTES + 1))).validate(), Err(WireError::Answer));
    }

    #[test]
    fn the_diff_frames_round_trip_and_an_older_guest_skips_them() {
        let file = DiffFileRef { id: "f-1".into(), path: "src/a.rs".into(), old_path: None, status: DiffStatus::Added, additions: 2, deletions: 0, binary: false };
        let list = HostMsg::DiffFiles { revision: 3, from: 0, total: 1, files: vec![file], left_out: 1 };
        let frame = serde_json::to_value(&list).unwrap();
        assert_eq!(
            frame,
            json!({"type": "diff_files", "revision": 3, "from": 0, "total": 1, "left_out": 1, "files": [{"id": "f-1", "path": "src/a.rs", "status": "added", "additions": 2, "deletions": 0, "binary": false}]})
        );
        assert_eq!(HostMsg::from_frame(frame).unwrap(), Some(list));
        let hunks = vec![DiffHunk { header: "@@ -0,0 +1 @@".into(), rows: vec![DiffRow { kind: DiffRowKind::Addition, old: 0, new: 1, text: "x".into() }] }];
        let one = HostMsg::DiffFile { id: "f-1".into(), revision: 3, version: "a".repeat(64), state: DiffFileState::Text, hunks };
        assert_eq!(HostMsg::from_frame(serde_json::to_value(&one).unwrap()).unwrap(), Some(one));
        let newer = json!({"type": "diff_file", "id": "f-1", "revision": 3, "state": "folded", "extra": true});
        assert!(matches!(HostMsg::from_frame(newer).unwrap(), Some(HostMsg::DiffFile { state: DiffFileState::Other, .. })));
        let older = [
            "welcome",
            "denied",
            "snapshot",
            "row",
            "status",
            "guests",
            "proposal",
            "ended",
            "ends",
            "image",
            "role",
            "typing",
            "chat",
            "chat_history",
            "about",
            "documents",
            "document",
            "tasks",
            "task",
            "level",
            "answered",
            "threads",
            "thread_changed",
            "thread_gone",
            "thread_answer",
        ];
        for new in ["diff_files", "diff_file"] {
            assert!(!older.contains(&new) && HOST_MSG_TYPES.contains(&new), "{new}: an older guest reads it as unknown and skips it");
        }
        let about = json!({"type": "about", "session": "x", "parts": ["agent", "diff"]});
        assert_eq!(HostMsg::from_frame(about).unwrap(), Some(HostMsg::About { session: "x".into(), parts: vec![SharePart::Agent, SharePart::Diff] }));
    }

    #[test]
    fn a_thread_head_on_the_diff_names_its_rows_and_one_from_an_older_host_has_none() {
        let older = json!({"id": "t1", "revision": 1, "quote": "q", "line": 4, "by": {"name": "Jo"}});
        let head: ThreadHead = serde_json::from_value(older.clone()).unwrap();
        assert_eq!(head.span, None);
        assert_eq!(serde_json::to_value(&head).unwrap().get("span"), None, "a document thread looks as it did");
        let span = DiffSpan { start: DiffPoint { side: DiffSide::Old, line: 4 }, end: DiffPoint { side: DiffSide::New, line: 5 } };
        let on_diff = ThreadHead { span: Some(span), ..head };
        let frame = serde_json::to_value(&on_diff).unwrap();
        assert_eq!(frame["span"], json!({"start": {"side": "old", "line": 4}, "end": {"side": "new", "line": 5}}));
        assert_eq!(serde_json::from_value::<ThreadHead>(frame).unwrap(), on_diff);
    }

    #[test]
    fn a_diff_frame_outside_its_limits_fails_validation() {
        let ask = |ids: Vec<&str>| GuestMsg::OpenDiffFiles { ids: ids.into_iter().map(Into::into).collect() };
        assert_eq!(ask(vec!["f-1"]).validate(), Ok(()));
        assert_eq!(ask(vec![]).validate(), Err(WireError::DiffFiles));
        assert_eq!(ask(vec!["f-1"; MAX_DIFF_ASK + 1]).validate(), Err(WireError::DiffFiles));
        for id in ["src/a.rs", "../a", "f 1", ""] {
            assert_eq!(ask(vec!["f-1", id]).validate(), Err(WireError::DiffFiles), "{id:?}");
            assert_eq!(GuestMsg::CloseDiffFiles { ids: vec![id.into()] }.validate(), Err(WireError::DiffFiles), "{id:?}");
        }
        let at = |side, line| DiffPoint { side, line };
        let start = |file: &str, version: &str, start: DiffPoint, req: &str| GuestMsg::StartDiffThread {
            req: req.into(),
            file: file.into(),
            version: version.into(),
            start,
            end: at(DiffSide::New, 3),
            text: "x".into(),
        };
        let version = "0123456789abcdef".repeat(4);
        assert_eq!(start("f-1", &version, at(DiffSide::Old, 1), "r1").validate(), Ok(()));
        assert_eq!(start("src/a.rs", &version, at(DiffSide::Old, 1), "r1").validate(), Err(WireError::DiffFiles));
        assert_eq!(start("f-1", "", at(DiffSide::Old, 1), "r1").validate(), Err(WireError::DiffPlace));
        assert_eq!(start("f-1", &version, at(DiffSide::Old, 0), "r1").validate(), Err(WireError::DiffPlace));
        assert_eq!(start("f-1", &version, at(DiffSide::Other, 1), "r1").validate(), Err(WireError::DiffPlace));
        assert_eq!(start("f-1", &version, at(DiffSide::Old, 1), "r 1").validate(), Err(WireError::ThreadId));
        assert_eq!(GuestMsg::SendDiffThreads { req: "r/1".into(), seen: 1 }.validate(), Err(WireError::ThreadId));
        assert_eq!(GuestMsg::SendDiffThreads { req: "r1".into(), seen: 1 }.thread_request(), Some("r1"));
        let unknown =
            json!({"type": "start_diff_thread", "req": "r1", "file": "f-1", "version": version, "start": {"side": "old", "line": 1}, "end": {"side": "new", "line": 1}, "text": "x", "path": "/etc"});
        assert!(serde_json::from_value::<GuestMsg>(unknown).is_err(), "no path field, nor any other");
        let branch = json!({"type": "open_diff_files", "ids": ["f-1"], "branch": "main"});
        assert!(serde_json::from_value::<GuestMsg>(branch).is_err());
    }

    #[test]
    fn the_level_and_how_an_answer_went_round_trip_and_an_older_guest_skips_them() {
        let level = HostMsg::Level { level: Some(CommandLevel::Skip) };
        let frame = serde_json::to_value(&level).unwrap();
        assert_eq!(frame, json!({"type": "level", "level": "skip"}));
        assert_eq!(HostMsg::from_frame(frame).unwrap(), Some(level));
        assert_eq!(HostMsg::from_frame(json!({"type": "level"})).unwrap(), Some(HostMsg::Level { level: None }), "a frame with no level reads as none");
        assert_eq!(HostMsg::from_frame(json!({"type": "level", "level": "sudo"})).unwrap(), Some(HostMsg::Level { level: Some(CommandLevel::Other) }));
        let answered = HostMsg::Answered { ask: "a1".into(), ok: false, why: Some("Only Jo can answer now".into()) };
        let frame = serde_json::to_value(&answered).unwrap();
        assert_eq!(HostMsg::from_frame(frame.clone()).unwrap(), Some(answered));
        assert!(HostMsg::from_frame(json!({"type": "answered"})).is_err(), "a known type that does not decode is an error");
        let older = ["welcome", "denied", "snapshot", "row", "status", "guests", "proposal", "ended", "ends", "image", "role", "typing", "chat", "chat_history", "about"];
        for new in ["level", "answered"] {
            assert!(!older.contains(&new) && HOST_MSG_TYPES.contains(&new), "{new}: an older guest reads it as unknown and skips it");
        }
    }

    #[test]
    fn a_welcome_carries_the_level_and_one_from_an_older_host_has_none() {
        let welcome = HostMsg::Welcome {
            version: PROTOCOL_VERSION,
            host: "h".into(),
            agent: "claude".into(),
            ends_at: None,
            you: GuestId(1),
            share: "sh-1".into(),
            role: Some(Role::Editor),
            can: vec![Can::Send, Can::Answer],
            level: Some(CommandLevel::Editors),
        };
        let frame = serde_json::to_value(&welcome).unwrap();
        assert_eq!(frame["level"], "editors");
        assert_eq!(frame["can"], json!(["send", "answer"]));
        assert_eq!(HostMsg::from_frame(frame).unwrap(), Some(welcome));
        let old = json!({"type": "welcome", "version": PROTOCOL_VERSION, "host": "h", "agent": "claude", "ends_at": null, "you": 1, "role": "editor", "can": ["send"]});
        assert!(matches!(HostMsg::from_frame(old).unwrap(), Some(HostMsg::Welcome { level: None, .. })));
    }

    /// `Can` as a build from before `Answer` has it.
    #[derive(Debug, PartialEq, Deserialize)]
    #[serde(rename_all = "snake_case")]
    enum OlderCan {
        Propose,
        Send,
        Stop,
        Chat,
        Typing,
        #[serde(other)]
        Other,
    }

    #[test]
    fn an_older_guest_reads_answer_as_a_capability_it_does_not_know() {
        let can = serde_json::to_value([Can::Send, Can::Answer]).unwrap();
        assert_eq!(can, json!(["send", "answer"]));
        assert_eq!(serde_json::from_value::<Vec<OlderCan>>(can).unwrap(), [OlderCan::Send, OlderCan::Other]);
        let _ = (OlderCan::Propose, OlderCan::Stop, OlderCan::Chat, OlderCan::Typing);
    }

    #[test]
    fn an_ask_row_carries_the_share_id_and_who_answered_and_an_older_row_has_neither() {
        let tool = RowTool {
            name: "Bash".into(),
            kind: Some("shell".into()),
            input: json!({"command": "ls"}),
            output: String::new(),
            status: RowToolStatus::Asking,
            nested_in: None,
            ask: Some("a1".into()),
            host_only: true,
            reason: Some("To list the folder".into()),
            by: Some(RowFrom { guest: Some(GuestId(2)), name: "Alex".into() }),
        };
        let frame = serde_json::to_value(&tool).unwrap();
        assert_eq!((&frame["ask"], &frame["host_only"], &frame["by"]["name"]), (&json!("a1"), &json!(true), &json!("Alex")));
        assert_eq!(serde_json::from_value::<RowTool>(frame).unwrap(), tool);
        let older = json!({"name": "Bash", "input": {}, "status": "asking"});
        let read: RowTool = serde_json::from_value(older).unwrap();
        assert_eq!((read.ask, read.host_only, read.reason, read.by), (None, false, None, None));
        let plain = RowTool { ask: None, host_only: false, reason: None, by: None, ..tool };
        let frame = serde_json::to_value(&plain).unwrap();
        assert!(frame.get("ask").is_none() && frame.get("host_only").is_none() && frame.get("reason").is_none() && frame.get("by").is_none(), "{frame}");
    }

    #[test]
    fn an_agents_reason_is_one_plain_line_and_clipped() {
        assert_eq!(clean_ask_reason("  Run the tests\n\nto check   the fix\t "), Some("Run the tests to check the fix".to_owned()));
        assert_eq!(clean_ask_reason("ok\u{202E}txt.exe\u{200B}\u{1b}[31m"), Some("oktxt.exe[31m".to_owned()), "nothing that hides or reorders words");
        assert_eq!(clean_ask_reason("ok\u{E0041}\u{E0042}\u{AD}\u{2028}fine"), Some("ok fine".to_owned()), "no tag that carries hidden words");
        assert_eq!(clean_ask_reason(" \n\u{200B} "), None);
        let long = clean_ask_reason(&"word ".repeat(400)).unwrap();
        assert_eq!(long.chars().count(), MAX_ASK_REASON_CHARS);
        assert!(long.ends_with('\u{2026}'), "{long}");
        let wide = "\u{1F600}".repeat(MAX_ASK_REASON_CHARS);
        assert_eq!(clean_ask_reason(&wide).as_deref(), Some(wide.as_str()), "the limit counts characters");
    }
}
