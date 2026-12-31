//! A session's agent as a conversation (`{ "view": "conversation", "props": { "session": id, "agent": name } }`), experimental behind
//! the `conversation` feature: messages, the agent's answers as Markdown, tool calls as rows that open to their input
//! and output, and Allow and Decline on a tool that asks. The agent stays its CLI (claude, codex or pi), run by the daemon in its structured
//! mode (`conversation.*` ops); this view only draws what the daemon holds and sends what the person writes.
//! The pane's right-click menu switches it with the agent's terminal in place (`conversation.switch`).

use crate::run_view::text_owned;
use std::cell::Cell;
use std::collections::{BTreeMap, HashSet};
use std::ops::Range;
use std::time::Instant;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_base::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use ktrlr_proto::{ErrorKind, RpcError};
use serde_json::{Value, json};

use crate::conversation_attachments::{self as attach, Chips};
use crate::conversation_completions as completions;
use crate::conversation_draft as draft;
mod context_meter;
mod extension_ui;
mod find;
mod history;
mod proposals;
pub(crate) use proposals::marked_text;
mod questions;
mod queue;
mod quotes;
mod senders;
mod session_info;
mod share;
mod shells;
mod subagent_transcript;
mod todos;
pub(crate) mod tracker;
mod turn_card;
use crate::daemon;
use crate::diff_view::data::RowKind;
use crate::diff_view::inline::{self as inline_diff, Line};
use crate::input_latency::{self, Phase, Surface, Trace};
use crate::question_card::{Place, Question, QuestionCard, QuestionCardEvent, from_agent_tool, is_shift_tab};
use crate::settings::{color as c, z};
use crate::status::AgentStatus;
use crate::ui::{self, Button, ButtonKind, Icon, mono, running_light, sidebar_icons, tokens};

pub const VIEW: &str = "conversation";

/// What the view asks the window to do: the window owns the pane, so it switches it back to the terminal.
pub enum ConversationViewEvent {
    /// Back to the agent's terminal, which is sent the text once it is ready: a command only the terminal runs.
    ToTerminal(Option<String>),
    /// A thumbnail asks for its image full size: the overlay view's props (`conversation_image::props`).
    OpenImage(Value),
    /// "Open in diff view" under an edit: the session's diff, as `diff.open` opens it.
    OpenDiff,
    /// A finished turn's card: the session's diff of that turn (`target` as `diff.target` takes it), at `path` when given.
    OpenTurnDiff {
        target: Value,
        path: Option<String>,
    },
    OpenDrive(crate::markdown::doc_links::ContextLink),
    /// A click on the share chip: who is in the share.
    ShowPeople {
        share: String,
    },
    /// The chat button: the share's Chat pane beside this one, or away again.
    ToggleChat {
        share: String,
    },
    /// The host started or stopped typing in the composer of a shared conversation: `share.typing`, best effort.
    Typing {
        share: String,
        on: bool,
    },
    /// Approve or Reject on a host's card: `share.approve` or `share.reject`.
    AnswerProposal {
        share: String,
        proposal: String,
        /// The digest of the text the card showed.
        digest: Option<String>,
        approve: bool,
    },
    /// A guest's answer to the host's agent, on a card its role lets it answer: `share.answer`. It never carries words for the agent: those
    /// need the host's yes, which a guest's screen does not ask for.
    GuestAnswer {
        ask: String,
        allow: bool,
        answers: BTreeMap<String, Vec<String>>,
    },
    /// Withdraw on a guest's own waiting row: `share.withdraw`.
    WithdrawProposal {
        proposal: String,
    },
    /// Edit on a rejected row: its words belong in the guest's composer again.
    EditProposal {
        text: String,
    },
}

impl EventEmitter<ConversationViewEvent> for ConversationView {}

/// What a guest may do with the host's asks, from the joined share: `can` once its role lists answer, the share's level for the faded card's
/// words, and the host's word on its last answer that did not reach the agent.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GuestAnswers {
    pub can: bool,
    pub level: Option<crate::sharing::commands::Level>,
    pub note: Option<String>,
}

/// Tool output lines drawn when a row is open. The daemon keeps 16 KiB of it.
const OUTPUT_LINES: usize = 40;
/// The hover group of the whole pane, whose drop zone shows while files are dragged over it.
const DROP_GROUP: &str = "conversation-drop";
/// The composer box's key in `anchors`: the completions hang from it.
const COMPOSER_ANCHOR: &str = "conversation-composer";
/// The completions show this many rows' height, then scroll.
const COMPLETION_HEIGHT: f32 = 8.0 * 36.0 + 8.0;
/// What an image the daemon cannot answer draws as. A guest's image whose bytes are only on their way has no note and
/// waits in the thumbnail's own box; the host's note, or "Image not available" on the host's own view, is a chip.
#[derive(Debug, PartialEq)]
enum Unavailable {
    Chip(String),
    Boxed(Option<String>),
}

fn unavailable_look(note: Option<&str>, guest: bool) -> Unavailable {
    let note = note.filter(|note| !note.is_empty()).map(str::to_owned);
    match (guest, note) {
        (false, note) => Unavailable::Chip(note.unwrap_or_else(|| "Image not available".to_owned())),
        (true, note) => Unavailable::Boxed(note),
    }
}

fn thumbnail_frame(inside: AnyElement) -> Div {
    div().flex().items_center().justify_center().w_full().h(z(THUMB_HEIGHT)).overflow_hidden().rounded(z(tokens::radius::MD)).border_1().border_color(c("border")).bg(c("code")).child(inside)
}

fn thumbnail_caption(name: impl Into<SharedString>) -> Div {
    div().w_full().truncate().text_size(z(tokens::text::CAPTION)).text_color(c("dim")).child(name.into())
}

/// A thumbnail's box, in design px: every image takes the same room, so a row never moves while its images load.
const THUMB_WIDTH: f32 = 160.0;
const THUMB_HEIGHT: f32 = 104.0;
/// The least room either side of the column, in design px: a pane narrower than the column uses its whole width.
const LANE_MARGIN: f32 = 20.0;
/// The person's bubble's inner room on each side.
const BUBBLE_PAD_X: f32 = 14.0;
/// An attachment chip above the composer's text, in design px: one height, so a picture arriving changes nothing.
/// An attachment badge (Hayden, t-84ydou9k): a small pill like the composer's other chips.
const FILE_CHIP_HEIGHT: f32 = 20.0;
const FILE_PICTURE: f32 = 14.0;
const FILE_REMOVE: f32 = 12.0;
/// The most characters of a file's name a badge shows; the full name is its tooltip.
const FILE_NAME_CHARS: usize = 22;
/// Every vertical space in the conversation, in design px (Hayden on t-x3z7psac: spacing is consistent across the
/// whole conversation). The design doc's "Spacing" table lists which gap uses which.
pub(crate) mod space {
    /// Above and below each of the person's messages, and under the feed's last message: what marks a turn.
    pub const TURN: f32 = 32.0;
    /// Between the blocks of one turn: a reply's paragraphs and the run lines, events and cards between them.
    pub const BLOCK: f32 = 14.0;
    /// Inside a block: a card's sections, a bubble's parts, thumbnails under their message.
    pub const STACK: f32 = 6.0;
    /// Between the cards of an open run, and between a label and its detail.
    pub const TIGHT: f32 = 4.0;
    /// Between a label and its detail line.
    pub const HAIR: f32 = 2.0;
    /// Between the items laid out on one row: icon, words, mark.
    pub const ROW: f32 = 8.0;
    /// Above the first row.
    pub const TOP: f32 = 16.0;
    /// Inside a plan card, between its parts and around its edge.
    pub const CARD: f32 = 14.0;
}

/// The least height of every one-line dim row (run lines, events, card headers, the interrupt divider): about the
/// text's own line height, so the space around a row is the gap that `gap_before` gives it, not slack inside the row.
const DIM_ROW: f32 = 22.0;
/// The send button: a 28 px control, as `radius::CONTROL` is drawn for.
pub(crate) const SEND: f32 = 28.0;

/// The composer's bottom row holds what acts on the next message (Hayden, t-du0xurze): attach at the left, the model
/// and the send button at the right. The controls are shorter than the send button and sit on its bottom edge
/// (Hayden, t-tnp26qrl). In a narrow pane the model's name gives way, so the send button stays inside the box.
fn control_row(attach: AnyElement, model: Option<AnyElement>, send: AnyElement) -> gpui::Div {
    let model = model.map(|model| div().flex().min_w_0().child(model));
    div().flex().items_end().gap(z(space::TIGHT)).child(attach).child(div().flex_1()).children(model).child(send)
}

/// What the send button is right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SendLook {
    /// Nothing to send: a neutral square that does nothing.
    Rest,
    Ready,
    /// The agent works and the composer is empty, so the button interrupts the turn.
    Stop,
}

/// A message to send always wins, so a person can queue one while the agent works; the button stops the turn only
/// when Enter would send nothing.
fn send_look(can_write: bool, has_message: bool, turn_runs: bool) -> SendLook {
    match (can_write, has_message, turn_runs) {
        (true, true, _) => SendLook::Ready,
        (true, false, true) => SendLook::Stop,
        _ => SendLook::Rest,
    }
}

/// The composer's placeholder: who the message goes to and the marks that open a completion. `$` shows only for an
/// agent that lists a `$` command (codex's skills).
fn placeholder_words(view: &Value) -> String {
    let Some(agent) = view["agent"].as_str().filter(|a| !a.is_empty()) else { return "Message".to_owned() };
    let dollar = view["commands"].as_array().into_iter().flatten().any(|c| c["insert"].as_str().is_some_and(|i| i.starts_with('$')));
    let skills = if dollar { ", $ skills" } else { "" };
    format!("Message {}. @ files, / commands{skills}, ! shell", crate::programs::name(agent))
}

/// The one inset of a run (Hayden on t-x3z7psac: one inset for the whole run): its cards, their bodies and a
/// subagent's records start where the run line's words do, past its chevron.
const RUN_INSET: f32 = sidebar_icons::CHEVRON + space::ROW;

/// The space above the row of `kind`, after a row of `prev` (`None` for the first). `same_run` says both are cards
/// of one open run.
fn gap_before(prev: Option<&str>, kind: &str, same_run: bool) -> f32 {
    let gap = match prev {
        None => space::TOP,
        Some(_) if same_run => space::TIGHT,
        Some(prev) if prev == "user" || kind == "user" => space::TURN,
        Some(_) => space::BLOCK,
    };
    // A reply's action row is empty room until hovered, so it stands in for most of the gap under the reply.
    if prev == Some("assistant") { (gap - REPLY_ACTIONS - space::TIGHT).max(space::TIGHT) } else { gap }
}
/// Lines of a tool's output shown before "Show all", and of a diff or a new file shown in a card.
const CLIPPED_LINES: usize = 10;
const PREVIEW_LINES: usize = 12;
/// The most an opened output, diff or pasted text takes in the feed before it scrolls in its card: about 24 lines of
/// `text::DETAIL` mono (Hayden, t-faevrb1p: long Bash output and diffs took over the screen).
const CARD_CAP: f32 = 400.0;
/// The room a capped box keeps at its right for its scroll bar.
const CAP_BAR_ROOM: f32 = 12.0;
/// The hover group of an assistant reply, whose copy buttons show only while it is hovered.
const REPLY_GROUP: &str = "conversation-reply";
/// The height of the row of copy actions under each assistant reply.
const REPLY_ACTIONS: f32 = 24.0;

pub struct ConversationView {
    session: String,
    /// The agent whose conversation this is, by its name in the session (pane props `agent`).
    agent: String,
    composer: Entity<TextareaState>,
    /// Where Up and Down are in the messages the person sent.
    history: history::History,
    /// Where the unsent words and files are kept, so a quit or a crash does not lose them.
    draft_file: std::path::PathBuf,
    /// Quotes waiting in the composer, each with its comment field (t-aduul6pd).
    quotes: Vec<QuoteCard>,
    /// The prompt queue's strip: what the view's rows do and where Edit put their files (t-3d4ww2ce).
    queue: queue::Strip,
    /// A settled selection in a reply, for the Quote button that floats at its end.
    quote_pick: Option<QuotePick>,
    pending_send: bool,
    /// Whether the composer was empty when the pane last drew its send button.
    composer_empty: bool,
    /// The last composer edit, until a render of this pane shows it, for the slow-key diagnostic.
    latency: Cell<Option<Trace>>,
    /// The placeholder the composer shows now, set again only when the view's agent or commands change it.
    placeholder: String,
    /// Whether the composer's text is a `!` shell command, as the pane last drew it.
    shell_mode: bool,
    /// The `@` or `/` completions open at the composer's cursor.
    completion: Option<Completion>,
    /// The text Esc closed the completions for; they come back once it changes.
    completion_closed: Option<String>,
    /// Numbers each `conversation.files` call, so only the newest answer shows.
    files_asked: u64,
    /// Tool rows the person opened.
    open: HashSet<String>,
    /// A message whose `/command` the agent does not list, held once with a warning; sent as text when sent again.
    unknown_warned: Option<String>,
    /// The scroll of each capped card, by its key: a card keeps its place while the feed draws it again.
    scrolls: std::cell::RefCell<std::collections::HashMap<String, ScrollHandle>>,
    /// The focus of each reply's two copy actions (Markdown, plain text), by item id, so Tab reaches them.
    reply_focus: std::cell::RefCell<std::collections::HashMap<String, [FocusHandle; 2]>>,
    /// The card of each open agent question, by request. It holds the person's picks until the agent takes them.
    questions: std::collections::HashMap<String, Entity<QuestionCard>>,
    /// The note field of each open plan card, by request: what Keep planning tells the agent.
    plan_notes: std::collections::HashMap<String, Entity<InputState>>,
    /// Lays out only the items in view, so a long conversation costs what the pane shows. It follows the end while
    /// the person has not scrolled up.
    list: ListState,
    /// What the items say as a whole, for `seen_revision`.
    facts: Facts,
    /// People share the conversation now, as the name lines were last measured (`senders`).
    shared_now: bool,
    /// The held conversation's `revision` the list matches, and each item's, so a change remeasures only what moved.
    seen_revision: u64,
    seen_items: Vec<daemon::ItemMark>,
    /// Whether the list's last row drew the turn's activity line when it was last measured.
    seen_live: bool,
    /// The session's name the header drew: a rename is news for this view, other sessions' changes are not.
    seen_name: Option<String>,
    /// Items that arrived while the person read further up; the jump button shows a dot for them.
    unseen: usize,
    /// Whether the last draw showed the jump button, so a scroll redraws the cached pane only when it should change.
    jump_shown: std::cell::Cell<bool>,
    /// The first `conversation.show`: the pane shows its note until the daemon answers.
    load: ui::Load<()>,
    /// The last failed call, shown above the composer until the next one.
    error: Option<String>,
    /// Not-sent rows whose Send again or Dismiss is on its way: a second click does nothing.
    resolving: HashSet<String>,
    /// Thumbnails by image id, asked for the first time each is drawn.
    images: std::collections::HashMap<String, crate::conversation_image::Loaded>,
    /// The loads of `images`, by id. They end with the view, which takes the images still queued off the queue.
    image_loads: std::collections::HashMap<String, Task<()>>,
    /// The pane's width from the last frame, for the column's side padding.
    pane_width: std::rc::Rc<std::cell::Cell<Pixels>>,
    /// The feed's height from the last frame, for the message tracker.
    feed_height: std::rc::Rc<std::cell::Cell<Pixels>>,
    /// The feed's place in the window from the last frame: the Quote button shows only over it.
    feed_bounds: std::rc::Rc<std::cell::Cell<Bounds<Pixels>>>,
    tracker: tracker::Tracker,
    find: find::Find,
    /// The padding the list's rows were measured with: a width setting change remeasures them.
    seen_padding: Pixels,
    /// The files of the message being written, and the pictures of the images among them, by path.
    files: Chips,
    /// Pasted images still being written. Each channel closes when its file is there, or could not be made.
    saving: std::collections::HashMap<std::path::PathBuf, async_channel::Receiver<()>>,
    file_thumbs: std::collections::HashMap<std::path::PathBuf, crate::conversation_image::Loaded>,
    /// The `+` button's focus, so the keyboard reaches it.
    attach_focus: FocusHandle,
    /// The menu that is open, hung from its chip in the composer.
    chip_menu: Option<ChipMenu>,
    /// The rows that the subagents list keeps after a click on a Stop in it.
    subagent_rows: session_info::Rows,
    menu_list: ui::MenuList,
    /// The background shells popover's output reads and the shells the person dismissed.
    shells: shells::Shells,
    /// What the open cards of the conversation's subagents show.
    transcripts: subagent_transcript::Transcripts,
    /// A joined share's conversation (a guest reads it): the host's name. It has no composer, header or way to answer the agent, and
    /// its rows come from the joined share, not from a session.
    guest: Option<String>,
    /// What a guest may answer, from the joined share.
    guest_answers: GuestAnswers,
    /// The joined share this guest view reads, with its machine: its images come from `share.joined_image`.
    joined: Option<String>,
    /// The share chip is a stop on the Tab path: Enter and Space press it.
    share_focus: FocusHandle,
    /// The guests' proposals as the tail draws them: the host's cards and a guest's rows.
    proposals: proposals::Proposals,
    /// `daemon::share_changes` at the last draw.
    seen_shares: u64,
    /// What this composer last told the share's guests about the host typing.
    typing: crate::sharing::typing::Pinger,
    /// The shares whose Chat pane is on screen beside this one, and whether it shows the newest line.
    chats_shown: BTreeMap<String, bool>,
    anchors: ui::Anchors,
    /// The pending asks (`ask.create`) of this pane's agent, drawn in the tail row of its conversation.
    asks: Entity<crate::ask_card::AskCards>,
    _asks: Subscription,
    _watch: Task<()>,
    _composer: Subscription,
    _keys: Subscription,
    _tracker_blur: Subscription,
}

/// What a tool row says after the tool's name: the command, path or pattern it was given.
pub fn tool_summary(input: &Value) -> String {
    for key in ["command", "file_path", "path", "pattern", "url", "query", "description", "prompt"] {
        if let Some(value) = input[key].as_str().filter(|v| !v.trim().is_empty()) {
            return value.lines().next().unwrap_or_default().to_owned();
        }
    }
    String::new()
}

/// The tool kinds the view draws its own way. Agents name the same tool differently (claude `Bash`, codex
/// `commandExecution`, pi `bash`), so names compare case-insensitively.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ToolKind {
    Shell,
    Read,
    Write,
    Edit,
    Grep,
    Glob,
    Web,
    Todo,
    /// A call that starts subagents: claude's Task or Agent tool, or one whose subagents the daemon lists.
    Agent,
    /// claude's Skill tool: its output is the skill's Markdown once loaded.
    Skill,
    Other,
}

impl ToolKind {
    fn icon(self) -> Icon {
        match self {
            ToolKind::Shell => Icon::Terminal,
            ToolKind::Read | ToolKind::Write => Icon::Document,
            ToolKind::Edit => Icon::Pencil,
            ToolKind::Grep | ToolKind::Glob => Icon::Search,
            ToolKind::Web => Icon::ExternalLink,
            ToolKind::Todo => Icon::List,
            ToolKind::Agent => Icon::User,
            ToolKind::Skill => Icon::Lightbulb,
            ToolKind::Other => Icon::Code,
        }
    }
}

/// A tool call's kind: the daemon's `tool.kind`, else the app's own guess from the tool's name, which a daemon older
/// than the field needs.
fn tool_kind(tool: &Value) -> ToolKind {
    tool["kind"].as_str().and_then(kind_from_wire).unwrap_or_else(|| kind_by_name(tool["name"].as_str().unwrap_or_default()))
}

fn kind_from_wire(kind: &str) -> Option<ToolKind> {
    Some(match kind {
        "shell" => ToolKind::Shell,
        "read" => ToolKind::Read,
        "write" => ToolKind::Write,
        "edit" => ToolKind::Edit,
        "grep" => ToolKind::Grep,
        "glob" => ToolKind::Glob,
        "web" => ToolKind::Web,
        "todo" => ToolKind::Todo,
        "agent" => ToolKind::Agent,
        "skill" => ToolKind::Skill,
        _ => return None,
    })
}

fn kind_by_name(name: &str) -> ToolKind {
    match name.to_ascii_lowercase().as_str() {
        "bash" | "shell" | "commandexecution" | "exec_command" | "local_shell" => ToolKind::Shell,
        "read" | "read_file" => ToolKind::Read,
        "write" => ToolKind::Write,
        "edit" | "multiedit" => ToolKind::Edit,
        "grep" => ToolKind::Grep,
        "glob" | "find" | "ls" => ToolKind::Glob,
        "webfetch" | "websearch" => ToolKind::Web,
        "todowrite" => ToolKind::Todo,
        "task" | "agent" => ToolKind::Agent,
        "skill" => ToolKind::Skill,
        _ => ToolKind::Other,
    }
}

fn first_line(text: &str) -> &str {
    text.lines().next().unwrap_or_default().trim()
}

fn base_name(path: &str) -> &str {
    path.trim_end_matches('/').rsplit('/').next().unwrap_or(path)
}

fn path_of(input: &Value) -> &str {
    input["file_path"].as_str().or_else(|| input["path"].as_str()).unwrap_or_default()
}

/// The subagents a call lists. Empty for claude's Agent call, which stands for its one subagent itself.
fn subagents_of(tool: &Value) -> &[Value] {
    tool["subagents"].as_array().map_or(&[], Vec::as_slice)
}

/// How many of the subagents a call lists have not ended. One that has not started yet counts too.
fn open_subagents(tool: &Value) -> usize {
    subagents_of(tool).iter().filter(|c| matches!(c["status"].as_str(), Some("queued" | "running"))).count()
}

/// How many subagents a call that goes on waits for.
fn waits_on(tool: &Value) -> usize {
    if subagents_of(tool).is_empty() { 1 } else { open_subagents(tool) }
}

/// The title and hint of a subagent call: what its one subagent does, or how many it has and their names.
fn subagent_header(tool: &Value) -> (String, String) {
    let words = |v: &Value| v.as_str().map(first_line).unwrap_or_default().to_owned();
    let failed: Vec<&Value> = subagents_of(tool).iter().filter(|c| c["status"] == "failed").collect();
    let (title, hint) = match subagents_of(tool) {
        [] => (words(&tool["input"]["description"]), words(&tool["input"]["subagent_type"])),
        [child] => (words(&child["title"]), failed.first().map(|c| words(&c["error"])).filter(|e| !e.is_empty()).unwrap_or_else(|| words(&child["kind"]))),
        children => {
            let names: Vec<String> = children.iter().map(|c| words(&c["title"])).collect();
            let hint = if failed.is_empty() { String::new() } else { format!("{} failed", failed.len()) };
            return (format!("{} subagents  {}", children.len(), names.join(", ")), hint);
        }
    };
    (format!("Subagent  {title}").trim_end().to_owned(), hint)
}

/// A tool card's kind, title and dim hint: the words a person scans, never the input's JSON.
fn tool_header(tool: &Value) -> (ToolKind, String, String) {
    let (kind, name, input) = (tool_kind(tool), tool["name"].as_str().unwrap_or_default(), &tool["input"]);
    let s = |key: &str| input[key].as_str().unwrap_or_default();
    let (title, hint) = match kind {
        ToolKind::Shell => {
            let (command, description) = (first_line(s("command")), s("description").trim());
            // Without a description the command is the title already; repeating it as the hint is noise.
            if name == "!" {
                (format!("! {command}"), String::new())
            } else if is_titled_by_command(tool) {
                (command.to_owned(), String::new())
            } else {
                (description.to_owned(), command.to_owned())
            }
        }
        ToolKind::Read => {
            let (offset, limit) = (input["offset"].as_u64(), input["limit"].as_u64());
            let range = match (offset, limit) {
                (Some(o), Some(l)) => format!("L{o}-{}", o + l),
                (Some(o), None) => format!("L{o}"),
                (None, Some(l)) => format!("L1-{l}"),
                (None, None) => String::new(),
            };
            (format!("Read  {}", path_of(input)), range)
        }
        ToolKind::Write => (format!("Write  {}", path_of(input)), String::new()),
        ToolKind::Edit => {
            let (added, removed) = edit_counts(&edit_files(input));
            (format!("Edit  {}", path_of(input)), format!("+{added} -{removed}"))
        }
        ToolKind::Grep => (format!("Grep  {} in {}", s("pattern"), Some(s("path")).filter(|p| !p.is_empty()).unwrap_or(".")), String::new()),
        ToolKind::Glob if name.eq_ignore_ascii_case("ls") => (format!("List  {}", Some(s("path")).filter(|p| !p.is_empty()).unwrap_or(".")), String::new()),
        ToolKind::Glob => (format!("Glob  {}", s("pattern")), String::new()),
        ToolKind::Web => (format!("{name}  {}", Some(s("url")).filter(|u| !u.is_empty()).unwrap_or(s("query"))), String::new()),
        ToolKind::Todo => ("Todos".to_owned(), String::new()),
        ToolKind::Agent => subagent_header(tool),
        ToolKind::Skill => (format!("Skill  {}", s("skill")), first_line(s("args")).to_owned()),
        ToolKind::Other => (tool_words(name), tool_summary(input)),
    };
    (kind, title, hint)
}

/// Whether a call's title is the command itself, which reads as code, and not words about it.
fn is_titled_by_command(tool: &Value) -> bool {
    let described = tool["input"]["description"].as_str().is_some_and(|d| !d.trim().is_empty());
    tool_kind(tool) == ToolKind::Shell && (tool["name"] == "!" || !described)
}

/// An MCP tool by its server and its own name: claude calls them `mcp__<server>__<tool>`.
fn tool_words(name: &str) -> String {
    match name.strip_prefix("mcp__").and_then(|n| n.split_once("__")) {
        Some((server, tool)) if !server.is_empty() && !tool.is_empty() => format!("{server}: {tool}"),
        _ => name.to_owned(),
    }
}

/// Each file an edit tool call changes, with its diff: claude's `Edit` and `MultiEdit` and pi's `edit` carry old and
/// new text for one file, codex's file change carries a diff per file (`files`, from the daemon).
fn edit_files(input: &Value) -> Vec<(String, Vec<Line>)> {
    if let Some(files) = input["files"].as_array() {
        return files
            .iter()
            .map(|file| {
                let diff = file["diff"].as_str().unwrap_or_default();
                let lines = match file["kind"].as_str() {
                    Some("add") => inline_diff::all(RowKind::Addition, diff),
                    Some("delete") => inline_diff::all(RowKind::Deletion, diff),
                    _ => inline_diff::from_unified(diff),
                };
                (file["path"].as_str().unwrap_or_default().to_owned(), lines)
            })
            .collect();
    }
    let side = |v: &Value, keys: [&str; 2]| keys.iter().find_map(|k| v[*k].as_str()).map(str::to_owned);
    let pair = |v: &Value| Some((side(v, ["old_string", "oldText"])?, side(v, ["new_string", "newText"]).unwrap_or_default())).or_else(|| Some((String::new(), side(v, ["new_string", "newText"])?)));
    let pairs: Vec<(String, String)> = match input["edits"].as_array() {
        Some(edits) => edits.iter().filter_map(pair).collect(),
        None => pair(input).into_iter().collect(),
    };
    if pairs.is_empty() {
        return Vec::new();
    }
    let mut lines = Vec::new();
    for (old, new) in pairs {
        if !lines.is_empty() {
            lines.push(Line::Gap);
        }
        lines.extend(inline_diff::from_edit(&old, &new));
    }
    vec![(path_of(input).to_owned(), lines)]
}

/// Lines added and removed across `files`.
fn edit_counts(files: &[(String, Vec<Line>)]) -> (usize, usize) {
    files.iter().map(|(_, lines)| inline_diff::counts(lines)).fold((0, 0), |(a, r), (fa, fr)| (a + fa, r + fr))
}

/// A shell command with its leading `cd <path> && ` shortened to `cd …/<last folder> && `; the copy button keeps the
/// full command.
fn shorten_cd(command: &str) -> String {
    let Some((path, rest)) = command.strip_prefix("cd ").and_then(|c| c.split_once(" && ")) else { return command.to_owned() };
    let path = path.trim().trim_matches(['"', '\'']).trim_end_matches('/');
    match path.rsplit_once('/') {
        Some((parent, last)) if !parent.is_empty() && !last.is_empty() => format!("cd \u{2026}/{last} && {rest}"),
        _ => command.to_owned(),
    }
}

/// The first `limit` lines of `text`, and how many lines it has.
fn clip_lines(text: &str, limit: usize) -> (String, usize) {
    let lines: Vec<&str> = text.lines().collect();
    (lines.iter().take(limit).copied().collect::<Vec<_>>().join("\n"), lines.len())
}

/// A subagent's own records belong to the run of the call that started it, whatever their kind.
fn is_run_item(item: &Value) -> bool {
    (matches!(item["kind"].as_str(), Some("tool" | "thinking")) && !is_person_shell(item) && asked_line(item).is_none()) || is_subagents(item)
}

/// What the row of a call says that asked the person and went on. It stands between the runs, so the person finds the place later.
fn asked_line(item: &Value) -> Option<String> {
    let is_own_call = item["kind"] == "tool" && !is_subagents(item) && !item["tool"]["nested_in"].is_string();
    is_own_call.then(|| ktrlr_card::asked_line(&item["tool"])).flatten()
}

/// The rows to measure again when the rows `changed`: a run's first row draws the run's line, so a run counts as a whole. A call that
/// turns out to be an ask leaves its run and splits it, so the runs on both its sides count too.
fn rows_to_measure(items: &[Value], changed: Range<usize>) -> Range<usize> {
    let mut rows = run_bounds(items, changed.start).start..changed.end;
    if items[changed].iter().any(|item| asked_line(item).is_some()) {
        rows.start = run_bounds(items, rows.start.saturating_sub(1)).start;
        rows.end = run_bounds(items, rows.end).end.min(items.len());
    }
    rows
}

/// A reply, or a thought that is over, with no words: a model that hides its reasoning sends such thoughts. There is nothing to read, so it
/// draws no row of its own.
fn is_wordless(item: &Value) -> bool {
    let silent = item["kind"] == "assistant" || item["kind"] == "thinking" && item["streaming"] != true;
    silent && item["text"].as_str().unwrap_or_default().trim().is_empty()
}

fn is_subagents(item: &Value) -> bool {
    item["parent"].is_string()
}

/// How many levels under its run the row `at` of an open `run` sits, or None while a call above it is closed. A subagent's
/// record and a call that another call made show under that call. One that started subagents shows also while the call that
/// made it is closed.
fn depth_in_run(run: &[Value], at: usize, is_open: impl Fn(&str) -> bool) -> Option<usize> {
    let item = &run[at];
    if let Some(parent) = item["parent"].as_str() {
        return is_open(parent).then_some(1);
    }
    let (mut depth, mut row) = (0, at);
    while let Some(caller) = run[row]["tool"]["nested_in"].as_str() {
        // A caller that is not in the run cannot be opened here, so the call stands on its own.
        let Some(above) = run[..row].iter().rposition(|i| i["id"] == caller) else { break };
        if !is_open(caller) {
            return (tool_kind(&item["tool"]) == ToolKind::Agent).then_some(0);
        }
        (depth, row) = (depth + 1, above);
    }
    Some(depth)
}

/// The run's own items, without its subagents' records.
fn own_items(items: &[Value]) -> Vec<Value> {
    items.iter().filter(|i| !is_subagents(i)).cloned().collect()
}

/// The run `ix` belongs to: the maximal stretch of consecutive tool and thinking items around it, or `ix..ix + 1` for
/// any other item.
fn run_bounds(items: &[Value], ix: usize) -> Range<usize> {
    if !items.get(ix).is_some_and(is_run_item) {
        return ix..ix + 1;
    }
    let start = items[..ix].iter().rposition(|i| !is_run_item(i)).map_or(0, |p| p + 1);
    let end = items[ix..].iter().position(|i| !is_run_item(i)).map_or(items.len(), |p| ix + p);
    start..end
}

/// What `now` has that `seen` does not: the places of the rows that came in, and the range from the first to the last held row that
/// changed. When a held row is gone or moved, the rows pair by their place, so new ones count as added at the end.
fn row_changes(seen: &[daemon::ItemMark], now: &[daemon::ItemMark]) -> (Vec<Range<usize>>, Option<Range<usize>>) {
    let mut held = seen.iter().copied().peekable();
    let mut before: Vec<Option<daemon::ItemMark>> = now.iter().map(|mark| held.next_if(|was| was.row == mark.row)).collect();
    if held.peek().is_some() {
        before = (0..now.len()).map(|ix| seen.get(ix).copied()).collect();
    }
    let mut added: Vec<Range<usize>> = Vec::new();
    for ix in (0..now.len()).filter(|ix| before[*ix].is_none()) {
        match added.last_mut().filter(|range| range.end == ix) {
            Some(range) => range.end += 1,
            None => added.push(ix..ix + 1),
        }
    }
    let changed = |ix: &usize| before[*ix].is_some_and(|was| was != now[*ix]);
    let changed = (0..now.len()).find(changed).zip((0..now.len()).rfind(changed)).map(|(first, last)| first..last + 1);
    (added, changed)
}

fn is_live(item: &Value) -> bool {
    item["streaming"] == true || matches!(item["tool"]["status"].as_str(), Some("running" | "asking"))
}

fn is_asking(item: &Value) -> bool {
    item["tool"]["status"] == "asking"
}

/// "20s", "3m 5s": at least a second.
fn duration_words(ms: u64) -> String {
    let secs = (ms / 1000).max(1);
    match (secs / 60, secs % 60) {
        (0, s) => format!("{s}s"),
        (m, 0) => format!("{m}m"),
        (m, s) => format!("{m}m {s}s"),
    }
}

/// When `item` started and ended. The daemon makes a row for a run that no call started, and that row starts and ends at once: its
/// subagents have the time, once they have all ended.
fn times_of(item: &Value) -> (Option<u64>, Option<u64>) {
    let own = (item["started_at"].as_u64(), item["ended_at"].as_u64());
    let subagents = subagents_of(&item["tool"]);
    if subagents.is_empty() || own.0.is_none() || own.0 != own.1 {
        return own;
    }
    if open_subagents(&item["tool"]) > 0 {
        return (None, None);
    }
    (subagents.iter().filter_map(|s| s["started_at"].as_u64()).min(), subagents.iter().filter_map(|s| s["ended_at"].as_u64()).max())
}

/// The time from the earliest start to the latest end among `items`, when the daemon sent both.
fn duration_between<'a>(items: impl IntoIterator<Item = &'a Value> + Clone) -> Option<String> {
    let start = items.clone().into_iter().filter_map(|i| times_of(i).0).min()?;
    let end = items.into_iter().filter_map(|i| times_of(i).1).max()?;
    Some(duration_words(end.saturating_sub(start)))
}

/// The completions open in the composer: the word that asked, its rows, and the keyboard's row.
struct Completion {
    trigger: completions::Trigger,
    rows: Vec<completions::Row>,
    at: usize,
}

/// The run's one line.
#[derive(Debug, PartialEq)]
struct RunLine {
    live: bool,
    /// How many of its calls failed.
    failed: usize,
    text: String,
}

fn summarize_run(items: &[Value]) -> RunLine {
    let items = &own_items(items)[..];
    let working: usize = items.iter().filter(|i| tool_kind(&i["tool"]) == ToolKind::Agent && is_live(i)).map(|i| waits_on(&i["tool"])).sum();
    if working > 0 {
        return RunLine { live: true, failed: 0, text: format!("Waiting on {}", plural(working, "subagent", "subagents")) };
    }
    let failed = items.iter().filter(|i| i["tool"]["status"] == "failed").count();
    // The status line under the feed names the live step; the run line says only what the run did so far.
    if items.iter().any(is_live) {
        let did = run_overview(items, 0);
        return RunLine { live: true, failed, text: if did.is_empty() { "Working".to_owned() } else { did } };
    }
    let thinking_only = items.iter().all(|i| i["kind"] == "thinking");
    let took = duration_between(items);
    let in_background = items.iter().map(|i| open_subagents(&i["tool"])).sum();
    let left = shells::left_running(items, in_background).map(|l| format!(" \u{b7} {l}")).unwrap_or_default();
    let text = match (thinking_only, took) {
        (true, Some(took)) => format!("Thought {took}"),
        (true, None) => "Thought".to_owned(),
        (false, took) => {
            let did = run_overview(items, in_background);
            // Transcripts read back from disk carry no times: then the line says only what the run did.
            match (took, did.is_empty()) {
                (Some(took), true) => format!("Worked for {took}"),
                (Some(took), false) => format!("{did} \u{b7} {took}"),
                (None, true) => "Worked".to_owned(),
                (None, false) => did,
            }
        }
    };
    RunLine { live: false, failed, text: text + &left }
}

/// `path` as a tool header shows it: relative to the session's checkout when inside it, else its last two parts.
fn short_path(path: &str, checkout: Option<&str>) -> String {
    if let Some(rest) = checkout.map(|c| c.trim_end_matches('/')).filter(|c| !c.is_empty()).and_then(|c| path.strip_prefix(c)).and_then(|r| r.strip_prefix('/')) {
        return rest.to_owned();
    }
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    if parts.len() <= 3 { path.to_owned() } else { format!("\u{2026}/{}", parts[parts.len() - 2..].join("/")) }
}

fn plural(count: usize, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

/// What a run did: "Explored 2 files, 1 search · edited login.ts · ran 1 command". The line names the subagents
/// `in_background` by themselves, so they do not count here.
fn run_overview(items: &[Value], in_background: usize) -> String {
    let items = &own_items(items)[..];
    let (mut files, mut searches, mut commands, mut agents) = (0, 0, 0, 0);
    let mut edited: Vec<&str> = Vec::new();
    for item in items.iter().filter(|i| i["kind"] == "tool") {
        match tool_kind(&item["tool"]) {
            ToolKind::Read => files += 1,
            ToolKind::Grep | ToolKind::Glob => searches += 1,
            ToolKind::Shell => commands += 1,
            ToolKind::Agent => agents += subagents_of(&item["tool"]).len().max(1),
            ToolKind::Write | ToolKind::Edit => {
                let file = base_name(path_of(&item["tool"]["input"]));
                if !file.is_empty() && !edited.contains(&file) {
                    edited.push(file);
                }
            }
            _ => {}
        }
    }
    agents = agents.saturating_sub(in_background);
    let mut parts = Vec::new();
    let explored: Vec<String> = [(files, "file", "files"), (searches, "search", "searches")].into_iter().filter(|(n, ..)| *n > 0).map(|(n, one, many)| plural(n, one, many)).collect();
    if !explored.is_empty() {
        parts.push(format!("Explored {}", explored.join(", ")));
    }
    if !edited.is_empty() {
        parts.push(format!("edited {}", edited.join(", ")));
    }
    if commands > 0 {
        parts.push(format!("ran {}", plural(commands, "command", "commands")));
    }
    if agents > 0 {
        parts.push(plural(agents, "subagent", "subagents"));
    }
    if let Some(first) = parts.first_mut() {
        first[..1].make_ascii_uppercase();
    }
    parts.join(" \u{b7} ")
}

fn run_key(first_id: &str) -> String {
    format!("{first_id}\u{0}run")
}

/// A reply's Markdown as plain text: headings, emphasis, code marks, link syntax and fences dropped, bullets kept as
/// "- ". Text inside a fence stays as written.
fn markdown_to_plain(markdown: &str) -> String {
    let mut out = Vec::new();
    let mut in_fence = false;
    for line in markdown.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            out.push(line.to_owned());
            continue;
        }
        let indent = &line[..line.len() - trimmed.len()];
        let hashes = trimmed.chars().take_while(|c| *c == '#').count();
        let body = if (1..=6).contains(&hashes) && trimmed[hashes..].starts_with(' ') { trimmed[hashes..].trim_start() } else { trimmed };
        let (bullet, rest) = ["- ", "* ", "+ "].iter().find_map(|m| body.strip_prefix(m)).map_or(("", body), |rest| ("- ", rest));
        out.push(format!("{indent}{bullet}{}", inline_plain(rest)));
    }
    out.join("\n")
}

fn inline_plain(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '`' | '*' => {}
            // Underscores inside a word are part of an identifier, not emphasis.
            '_' if i > 0 && chars[i - 1].is_alphanumeric() && chars.get(i + 1).is_some_and(|n| n.is_alphanumeric()) => out.push('_'),
            '_' => {}
            '!' if link_at(&chars, i + 1).is_some() => {}
            '[' => match link_at(&chars, i) {
                Some((label, end)) => {
                    out.push_str(&inline_plain(&label));
                    i = end;
                    continue;
                }
                None => out.push('['),
            },
            other => out.push(other),
        }
        i += 1;
    }
    out
}

/// A `[label](target)` starting at `at`: the label and the index after the closing parenthesis.
fn link_at(chars: &[char], at: usize) -> Option<(String, usize)> {
    if chars.get(at) != Some(&'[') {
        return None;
    }
    let close = (at + 1..chars.len()).find(|&j| chars[j] == ']')?;
    if chars.get(close + 1) != Some(&'(') {
        return None;
    }
    let end = (close + 2..chars.len()).find(|&j| chars[j] == ')')?;
    Some((chars[at + 1..close].iter().collect(), end + 1))
}

/// The bordered block an opened tool card draws its sections in.
/// The tool output claude answers a Skill call with before it hands over the skill's Markdown.
fn skill_loaded(output: &str) -> bool {
    !output.trim().is_empty() && !output.starts_with("Launching skill")
}

/// A skill's Markdown without claude's "Base directory for this skill:" line, which is for the model.
fn skill_text(markdown: &str) -> &str {
    match markdown.split_once('\n') {
        Some((first, rest)) if first.starts_with("Base directory for this skill:") => rest.trim_start(),
        _ => markdown,
    }
}

/// A skill's Markdown, read as a document in a quiet frame: what the agent got when it loaded the skill.
fn skill_markdown(id: &str, markdown: &str, machine: Option<String>) -> AnyElement {
    let body = crate::markdown::Body::new(format!("conversation-skill-{id}"), skill_text(markdown).to_owned())
        .from_machine(machine)
        .long_form(crate::markdown::reader::settings_for(crate::markdown::reader::Surface::Conversation));
    div().pt(z(space::TIGHT)).pb(z(space::STACK)).child(div().px(z(space::BLOCK)).py(z(space::ROW)).rounded(z(tokens::radius::MD)).border_1().border_color(c("border")).child(body)).into_any_element()
}

fn tool_frame() -> Div {
    div()
        .flex()
        .flex_col()
        .overflow_hidden()
        .rounded(z(tokens::radius::MD))
        .border_1()
        .border_color(c("border"))
        .bg(c("code"))
        .text_color(c("code_foreground"))
        .font_family(mono())
        .text_size(z(tokens::text::DETAIL))
}

/// A section of a tool frame with a copy button in its corner.
fn copy_section(key: String, shown: String, copy: String, window: &mut Window, cx: &mut App) -> Div {
    div().relative().p(z(space::ROW)).pr(z(36.0)).child(shown).child(copy_corner(key, copy, window, cx))
}

fn copy_corner(key: String, copy: String, window: &mut Window, cx: &mut App) -> Div {
    div().absolute().top(z(4.0)).right(z(4.0)).child(ui::copy_button::copy_button(key, copy.into(), window, cx))
}

/// `content` at most `CARD_CAP` tall, scrolling inside with the feed's scroll bar, so one long card never fills the pane.
/// A card shorter than the cap draws as it is, with no bar.
fn capped(key: &str, scroll: &ScrollHandle, content: impl IntoElement) -> Div {
    capped_to(CARD_CAP, key, scroll, content)
}

fn capped_to(cap: f32, key: &str, scroll: &ScrollHandle, content: impl IntoElement) -> Div {
    let selector = format!("conversation-cap-{key}");
    // The bar draws over the box's right edge: the content keeps that room, so the bar never covers a line's end.
    let body = div().id(SharedString::from(selector.clone())).debug_selector(move || selector).max_h(z(cap)).overflow_y_scroll().track_scroll(scroll).child(div().pr(z(CAP_BAR_ROOM)).child(content));
    let bar = gpui_base::Scrollbar::vertical(scroll).id(SharedString::from(format!("conversation-cap-bar-{key}"))).mode(gpui_base::ScrollbarMode::Always);
    div().relative().child(body).child(div().absolute().inset_0().child(bar))
}

/// The todo list the daemon read from the call (`tool.todos`).
fn todo_section(tool: &Value) -> Div {
    let steps = todos::steps_of(tool["todos"].as_array().map(Vec::as_slice).unwrap_or_default());
    div().flex().flex_col().gap(z(space::TIGHT)).p(z(space::ROW)).children(steps.iter().map(todos::plan_row))
}

/// An unknown tool's input as rows: strings raw, anything nested as pretty JSON.
fn input_rows(input: &Value) -> Vec<Div> {
    let Some(fields) = input.as_object() else { return Vec::new() };
    fields
        .iter()
        .map(|(key, value)| {
            let shown = value.as_str().map_or_else(|| serde_json::to_string_pretty(value).unwrap_or_default(), str::to_owned);
            div().flex().gap(z(space::ROW)).child(div().flex_none().text_color(c("dim")).child(key.clone())).child(div().min_w_0().child(shown))
        })
        .collect()
}

impl ConversationView {
    pub fn from_props(props: &Value, window: &mut Window, cx: &mut Context<Self>) -> Self {
        // The daemon's events name this machine's sessions bare; a pane given `local/s-1` would read and draw under a
        // key no event updates, and stay on its first answer.
        let session = daemon::own_id(props["session"].as_str().unwrap_or_default());
        let agent = props["agent"].as_str().unwrap_or_default().to_owned();
        // Enter sends and Shift+Enter is a new line. While an input method composes, the platform gives it Enter
        // first, so Enter commits the composition and never sends.
        let composer = cx.new(|cx| TextareaState::new(window, cx).auto_grow(1, 10).submit_on_enter(true));
        let subscription = cx.subscribe_in(&composer, window, |this, _, event: &InputEvent, window, cx| match event {
            InputEvent::PressEnter { secondary: false, shift: false } => {
                this.pending_send = true;
                cx.notify();
            }
            InputEvent::PressEnter { secondary: true, shift: false } => {
                this.queue.wants_queue = true;
                cx.notify();
            }
            InputEvent::Change => {
                let now = Instant::now();
                let mut trace = Trace::new(Surface::Composer, now);
                trace.mark(Phase::Applied, now);
                this.latency.set(Some(trace));
                input_latency::opened(trace, None, None, true);
                // Plain typing does not re-render this pane, so the next frame settles the edit.
                let view = cx.entity().downgrade();
                window.on_next_frame(move |_, cx| {
                    let _ = view.update(cx, |this, _| input_latency::finish(&this.latency, Instant::now(), || None));
                });
                this.composer_changed(cx);
                this.typing_edited_at(Instant::now(), cx);
            }
            InputEvent::Blur => this.stop_typing(cx),
            _ => {}
        });
        // The pane is drawn cached: it draws again only when its own conversation or its session's name moved.
        let watch = daemon::watch_view(cx, |this: &mut Self, cx| this.follow_daemon(cx));
        let composer_focus = composer.read(cx).focus_handle(cx);
        let this = cx.entity().downgrade();
        let keys = cx.intercept_keystrokes({
            move |event, window, cx| {
                let Some(this) = this.upgrade() else { return };
                if event.keystroke.key == "escape" && !event.keystroke.modifiers.modified() && this.read(cx).find_has_keyboard(window, cx) {
                    this.update(cx, |this, cx| this.close_find(window, cx));
                    cx.stop_propagation();
                    return;
                }
                if this.read(cx).chip_menu.is_some() && this.update(cx, |this, cx| this.menu_key(&event.keystroke, cx)) {
                    cx.stop_propagation();
                    return;
                }
                if this.update(cx, |this, cx| this.queue_key(&event.keystroke, window, cx)) {
                    cx.stop_propagation();
                    return;
                }
                if this.update(cx, |this, cx| this.leave_question(&event.keystroke, window, cx)) {
                    cx.stop_propagation();
                    return;
                }
                if !composer_focus.is_focused(window) {
                    return;
                }
                if this.read(cx).completion.as_ref().is_some_and(|c| !c.rows.is_empty()) && this.update(cx, |this, cx| this.completion_key(&event.keystroke, window, cx)) {
                    cx.stop_propagation();
                    return;
                }
                if is_backspace(&event.keystroke) && this.read(cx).composer.read(cx).value().is_empty() && this.update(cx, |this, cx| this.drop_last_file(cx)) {
                    cx.stop_propagation();
                    return;
                }
                if is_paste(&event.keystroke, event.keystroke.modifiers.secondary(cx)) && this.update(cx, |this, cx| this.paste_files(cx)) {
                    cx.stop_propagation();
                    return;
                }
                if this.read(cx).composer.read(cx).value().is_empty() && this.update(cx, |this, cx| this.ask_key(&event.keystroke, window, cx)) {
                    cx.stop_propagation();
                    return;
                }
                if this.update(cx, |this, cx| this.history_key(&event.keystroke, window, cx)) {
                    cx.stop_propagation();
                    return;
                }
                if is_shift_tab(&event.keystroke) {
                    let (session, agent) = this.read(cx).key();
                    if let Some(next) = daemon::with_conversation(&session, &agent, |c| c.and_then(|c| next_mode(&c.view)).map(str::to_owned)) {
                        this.update(cx, |this, cx| this.set_mode(&next, cx));
                        cx.stop_propagation();
                    }
                    return;
                }
                if jumps_on(&event.keystroke) && this.read(cx).composer.read(cx).value().is_empty() {
                    this.update(cx, |this, cx| this.jump_to_latest(cx));
                    cx.stop_propagation();
                    return;
                }
                if let Some(older) = steps_message(&event.keystroke)
                    && this.read(cx).composer.read(cx).value().is_empty()
                {
                    this.update(cx, |this, cx| this.step_message(older, cx));
                    cx.stop_propagation();
                    return;
                }
                let (session, agent) = this.read(cx).key();
                if daemon::with_conversation(&session, &agent, |c| c.is_some_and(|c| interrupts_on(&event.keystroke, &c.view, &c.items))) {
                    this.update(cx, |this, cx| this.interrupt(cx));
                    cx.stop_propagation();
                }
            }
        });
        // One row more than the items: the turn gap after the last one, so it scrolls with the feed (Hayden).
        let list = ListState::new(1, ListAlignment::Top, px(1000.0));
        list.set_follow_mode(FollowMode::Tail);
        // The pane is drawn cached, so a scroll redraws it only when the jump button comes or goes or the message
        // tracker lights another mark. The handler runs
        // while the list holds its state, so the list is read once the handler is done.
        list.set_scroll_handler({
            let this = cx.entity().downgrade();
            move |_, _, cx| {
                let this = this.clone();
                cx.defer(move |cx| {
                    let _ = this.update(cx, |view, cx| {
                        // The Quote button follows its text as the feed scrolls.
                        if view.quote_pick.is_some() {
                            cx.notify();
                        }
                        view.tracker.forget_jump();
                        view.transcripts.forget_pick();
                        if view.jump_wanted() != view.jump_shown.get() || view.tracker_moved() {
                            cx.notify();
                        }
                    });
                });
            }
        });
        let asks = cx.new(|cx| crate::ask_card::AskCards::new(crate::ask_card::Owner { session: session.clone(), agent: agent.clone() }, crate::ask_card::Shape::All, cx));
        // The cards sit in the list's last row, which the list measured with the asks it had then.
        let asks_changed = cx.subscribe(&asks, |this, _, event: &crate::ask_card::AskCardsEvent, cx| match event {
            crate::ask_card::AskCardsEvent::Changed => {
                let tail = this.seen_items.len();
                this.list.remeasure_items(tail..tail + 1);
                cx.notify();
            }
            crate::ask_card::AskCardsEvent::OpenCardCame => this.show_first_ask(cx),
        });
        let later = asks.read(cx).later().clone();
        cx.observe(&later, |_, _, cx| cx.notify()).detach();
        cx.subscribe_in(&later, window, |this, _, left: &crate::ask_card::LeftCard, window, cx| {
            if left.0.read(cx).field_focused(window, cx) {
                window.focus(&this.focus_target(cx), cx);
            }
        })
        .detach();
        let tracker = tracker::Tracker::new(cx);
        let tracker_blur = cx.on_focus_out(&tracker.focus, window, |this, _, _, cx| this.point_at(None, cx));
        let (session_key, agent_key) = (session.clone(), agent.clone());
        let mut view = ConversationView {
            asks,
            _asks: asks_changed,
            session,
            agent,
            composer,
            history: history::History::default(),
            draft_file: draft::path(&session_key, &agent_key),
            quotes: Vec::new(),
            queue: queue::Strip::default(),
            quote_pick: None,
            pending_send: false,
            composer_empty: true,
            latency: Cell::new(None),
            placeholder: String::new(),
            shell_mode: false,
            completion: None,
            completion_closed: None,
            files_asked: 0,
            open: HashSet::new(),
            unknown_warned: None,
            scrolls: Default::default(),
            reply_focus: Default::default(),
            questions: std::collections::HashMap::new(),
            plan_notes: std::collections::HashMap::new(),
            list,
            facts: Facts::default(),
            shared_now: false,
            seen_revision: 0,
            seen_items: Vec::new(),
            seen_live: false,
            seen_name: None,
            unseen: 0,
            jump_shown: std::cell::Cell::new(false),
            load: ui::Load::Loading,
            error: None,
            resolving: HashSet::new(),
            images: std::collections::HashMap::new(),
            image_loads: std::collections::HashMap::new(),
            pane_width: std::rc::Rc::new(std::cell::Cell::new(px(0.0))),
            feed_height: std::rc::Rc::new(std::cell::Cell::new(px(0.0))),
            feed_bounds: std::rc::Rc::new(std::cell::Cell::new(Bounds::default())),
            tracker,
            find: find::Find::default(),
            seen_padding: px(0.0),
            files: Chips::default(),
            saving: std::collections::HashMap::new(),
            file_thumbs: std::collections::HashMap::new(),
            attach_focus: cx.focus_handle(),
            chip_menu: None,
            subagent_rows: Default::default(),
            shells: shells::Shells::default(),
            transcripts: Default::default(),
            guest: props["guest"].as_bool().unwrap_or(false).then(String::new),
            joined: None,
            guest_answers: GuestAnswers::default(),
            share_focus: cx.focus_handle().tab_stop(true),
            proposals: Default::default(),
            seen_shares: daemon::share_changes(),
            typing: Default::default(),
            chats_shown: BTreeMap::new(),
            menu_list: ui::MenuList::default(),
            anchors: ui::Anchors::default(),
            _watch: watch,
            _composer: subscription,
            _keys: keys,
            _tracker_blur: tracker_blur,
        };
        if view.guest.is_some() {
            view.load = ui::Load::from_result(Ok::<(), String>(()));
        } else {
            view.load(cx);
            view.load_draft(window, cx);
        }
        view
    }

    /// The read-only conversation of a joined share: `session` is `joined::conversation_session`, `host` the name that answers its questions.
    /// How many answer cards (a question or a plan note) the view built. A guest's has none: it can answer nothing.
    #[cfg(test)]
    pub fn answer_cards(&self) -> usize {
        self.questions.len() + self.plan_notes.len()
    }

    /// Whether the feed follows its end, and how much of the measured feed is under the view.
    #[cfg(test)]
    pub fn end_state(&self) -> (bool, Pixels) {
        (self.list.is_following_tail(), self.below_view())
    }

    #[cfg(test)]
    pub fn scroll_feed_by(&self, by: Pixels) {
        self.list.scroll_by(by);
    }

    /// Reads the asks as the daemon's news does, which a test has none of.
    #[cfg(test)]
    pub fn refresh_asks(&self, cx: &mut Context<Self>) {
        self.asks.update(cx, |asks, cx| asks.refresh(cx));
    }

    pub fn guest(joined: &str, session: &str, agent: &str, host: &str, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut view = Self::from_props(&json!({ "session": session, "agent": agent, "guest": true }), window, cx);
        view.guest = Some(host.to_owned());
        view.joined = Some(joined.to_owned());
        view
    }

    /// What the joined share lets this guest answer now.
    pub fn set_guest_answers(&mut self, answers: GuestAnswers, cx: &mut Context<Self>) {
        if self.guest_answers != answers {
            self.guest_answers = answers;
            cx.notify();
        }
    }

    /// An answer from a card: `conversation.answer` for the host, the guest's `share.answer` by the share's id for the ask. A guest's
    /// answers allow, since answering the questions lets the agent go on; its decline carries no words.
    fn answer(&mut self, params: Value, cx: &mut Context<Self>) {
        if self.guest.is_none() {
            return self.call("conversation.answer", params, cx);
        }
        let answers: BTreeMap<String, Vec<String>> = serde_json::from_value(params["answers"].clone()).unwrap_or_default();
        let allow = params["allow"].as_bool().unwrap_or(!answers.is_empty());
        let Some(ask) = params["request"].as_str().map(str::to_owned) else { return };
        cx.emit(ConversationViewEvent::GuestAnswer { ask, allow, answers });
    }

    /// The host's name changed (the welcome came after the view was made).
    pub fn set_host(&mut self, host: &str, cx: &mut Context<Self>) {
        if self.guest.as_deref().is_some_and(|now| now != host) {
            self.guest = Some(host.to_owned());
            cx.notify();
        }
    }

    /// Brings the list up to the held conversation: new items are added where they went in, changed ones remeasured, and a
    /// conversation read again from the start replaces them all. Whether anything moved.
    fn sync_list(&mut self) -> bool {
        // A run's first row draws the run's line, so a change anywhere in a run, or a new item joining one, remeasures
        // from the run's start. The range is worked out against the held items, so one remeasure covers it.
        let Some((revision, items, added, remeasure, live, facts, arrived)) = daemon::with_conversation(&self.session, &self.agent, |c| {
            c.filter(|c| c.revision != self.seen_revision).map(|c| {
                let marks = c.item_marks.clone();
                let (added, changed) = row_changes(&self.seen_items, &marks);
                let mut range = changed.map(|r| rows_to_measure(&c.items, r));
                for at in added.iter().map(|rows| rows.start).filter(|at| *at > 0) {
                    if is_run_item(&c.items[at]) && is_run_item(&c.items[at - 1]) {
                        let join = run_bounds(&c.items, at - 1).start..at;
                        range = Some(range.map_or(join.clone(), |r| r.start.min(join.start)..r.end.max(join.end)));
                    }
                }
                let facts = Facts::of(c);
                let arrived: Vec<(usize, Pixels)> = facts.turn_cards.arrived_above(&self.facts.turn_cards, &c.items).map(|(ix, turn)| (ix, turn_card::height(turn))).collect();
                (c.revision, marks, added, range, live(&c.view), facts, arrived)
            })
        }) else {
            return false;
        };
        let old = self.seen_items.len();
        let shorter = items.len() < old;
        if !shorter {
            // First, so every place below is one in the new list.
            for rows in &added {
                self.list.splice(rows.start..rows.start, rows.len());
            }
            if !self.list.is_following_tail() && old > 0 {
                self.unseen += items.len() - old;
            }
        }
        // Before any remeasure: the rows' last measured places are what keep the reply still.
        for (ix, grows) in arrived {
            self.keep_still_under(ix, grows);
        }
        if shorter {
            self.list.reset(items.len() + 1);
        } else if let Some(range) = remeasure {
            self.list.remeasure_items(range);
        }
        if std::mem::replace(&mut self.seen_live, live) != live {
            self.list.remeasure_items(items.len()..items.len() + 1);
        }
        for ix in facts.turn_cards.moved(&self.facts.turn_cards) {
            self.list.remeasure_items(ix..ix + 1);
        }
        let was = std::mem::replace(&mut self.facts, facts);
        self.remeasure_senders(&was.senders, self.shared_now);
        self.seen_revision = revision;
        self.seen_items = items;
        true
    }

    /// Row `ix` is about to grow by `grows` at its bottom (a turn's card came) above a reply that may be on screen.
    /// The list keeps what its top row shows, so the reply would move down under someone reading it: the scroll moves by
    /// the same amount, in the same frame. A list that follows the end keeps following it, and a row off screen above
    /// moves nothing on screen anyway.
    fn keep_still_under(&mut self, ix: usize, grows: Pixels) {
        if self.list.is_following_tail() {
            return;
        }
        let (Some(row), Some(below)) = (self.list.bounds_for_item(ix), self.list.bounds_for_item(ix + 1)) else { return };
        let viewport = self.list.viewport_bounds();
        if below.top() >= viewport.bottom() {
            return;
        }
        let row_below_top = row.top() - viewport.top();
        if grows >= row_below_top {
            self.list.scroll_to(ListOffset { item_ix: ix, offset_in_item: grows - row_below_top });
        } else {
            self.list.scroll_by(grows);
        }
    }

    fn sync_name(&mut self) -> bool {
        let name = daemon::with_sessions(|d| d.items.get(&self.session).and_then(|s| s["name"].as_str().map(str::to_owned)));
        let moved = name != self.seen_name;
        self.seen_name = name;
        moved
    }

    /// The list's item at `ix`, read from the held conversation: one item, not the whole conversation, per draw.
    /// A run of tool calls and thinking is one line: the run's first row draws it, and the other rows have no height
    /// until the run opens.
    fn render_item_at(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if ix == self.seen_items.len() {
            return self.tail_row(window, cx);
        }
        match before_clear(ix, self.facts.cleared, self.open.contains(BEFORE_CLEAR)) {
            BeforeClear::After => self.render_item_at_shown(ix, window, cx),
            BeforeClear::Hidden => div().into_any_element(),
            BeforeClear::Folded(cleared) => div().px(self.lane_padding()).child(self.before_clear_row(cleared, false, cx)).into_any_element(),
            BeforeClear::OpenFirst(cleared) => {
                let row = self.before_clear_row(cleared, true, cx);
                let body = self.render_item_at_shown(ix, window, cx);
                div().flex().flex_col().child(div().px(self.lane_padding()).child(row)).child(div().opacity(tokens::fade::INACTIVE).child(body)).into_any_element()
            }
            BeforeClear::Open => div().opacity(tokens::fade::INACTIVE).child(self.render_item_at_shown(ix, window, cx)).into_any_element(),
        }
    }

    /// The row that holds the turns before the last `/clear`: folded, it says how many there are and that the agent no
    /// longer sees them; open, it folds them again. They stay readable, dimmed, because the person may want them.
    fn before_clear_row(&self, cleared: usize, open: bool, cx: &mut Context<Self>) -> AnyElement {
        let label = if open { "Hide the turns from before the clear".to_owned() } else { before_clear_label(cleared) };
        div()
            .id("conversation-before-clear")
            .flex()
            .items_center()
            .gap(z(space::ROW))
            .min_h(z(DIM_ROW))
            .cursor_pointer()
            .text_size(z(tokens::text::DETAIL))
            .text_color(c("dim"))
            .hover(|s| s.text_color(c("foreground")))
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_before_clear(cleared, cx)))
            .child(ui::icon(if open { Icon::ChevronDown } else { Icon::ChevronRight }, sidebar_icons::CHEVRON, c("dim")))
            .child(div().min_w_0().truncate().child(label))
            .into_any_element()
    }

    fn toggle_before_clear(&mut self, cleared: usize, cx: &mut Context<Self>) {
        if !self.open.remove(BEFORE_CLEAR) {
            self.open.insert(BEFORE_CLEAR.to_owned());
        }
        self.list.remeasure_items(0..cleared);
        cx.notify();
    }

    fn render_item_at_shown(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some((item, prev, run, line, fold, depth)) = daemon::with_conversation(&self.session, &self.agent, |c| {
            let c = c?;
            let item = c.items.get(ix)?.clone();
            let prev = c.items[..ix].iter().rev().find(|i| is_run_item(i) || !is_wordless(i)).and_then(|i| i["kind"].as_str().map(str::to_owned));
            if !is_run_item(&item) {
                return Some((item, prev, ix..ix + 1, None, None, None));
            }
            let run = run_bounds(&c.items, ix);
            let open = self.open.contains(&run_key(c.items[run.start]["id"].as_str().unwrap_or_default())) || c.items[run.clone()].iter().any(is_asking);
            let line = (ix == run.start && !is_subagents(&item)).then(|| summarize_run(&c.items[run.clone()]));
            let fold = c.items[run.clone()].iter().any(|i| !is_wordless(i)).then_some(open);
            let depth = depth_in_run(&c.items[run.clone()], ix - run.start, |id| self.open.contains(id)).filter(|_| open && !is_wordless(&item));
            Some((item, prev, run, line, fold, depth))
        }) else {
            return div().h(z(space::TURN)).into_any_element();
        };
        let in_run = is_run_item(&item);
        if in_run && line.is_none() && depth.is_none() || !in_run && is_wordless(&item) {
            // A row that is folded away or has no words draws nothing and takes no room, but the last one carries the turn's card under the run's line.
            let card = self.facts.turn_cards.get(ix).cloned().map(|turn| self.turn_card(&turn, cx));
            return div().px(self.lane_padding()).children(card).into_any_element();
        }
        let kind = item["kind"].as_str().unwrap_or_default();
        let top = gap_before(prev.as_deref(), kind, in_run && ix != run.start);
        let body = if in_run { self.render_run_row(line, fold, &item, depth, window, cx) } else { self.render_item(&item, window, cx) };
        let card = self.facts.turn_cards.get(ix).cloned().map(|turn| self.turn_card(&turn, cx));
        div().px(self.lane_padding()).pt(z(top)).child(body).children(card).into_any_element()
    }

    /// A row of a run: the first row draws the run's `line`, a row that shows its card, `depth` levels under the run's. `fold` says whether the
    /// run is open, and is None for one with nothing to open.
    fn render_run_row(&mut self, line: Option<RunLine>, fold: Option<bool>, item: &Value, depth: Option<usize>, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let card = depth.map(|depth| div().pl(z(RUN_INSET * (depth + 1) as f32)).child(self.render_card(item, window, cx)));
        let line = line.map(|line| self.run_line(line, text_owned(item, "id"), fold, window, cx));
        div().flex().flex_col().gap(z(space::TIGHT)).children(line).children(card).into_any_element()
    }

    /// The run as one dim line with a chevron, flush with the reply's text. A failed call tones the line, at its own
    /// size, rather than adding a badge. While a turn runs, its activity line says so and moves; a run moves by itself
    /// only when it outlives the turn (subagents in the background).
    fn run_line(&self, line: RunLine, first_id: String, fold: Option<bool>, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let toggle_id = first_id.clone();
        let chevron = format!("conversation-run-fold-{first_id}");
        let outlives_turn = line.live && !self.seen_live;
        let words = if outlives_turn { running_light(line.text, tokens::text::DETAIL, None, c("dim"), window, cx) } else { div().min_w_0().truncate().child(line.text).into_any_element() };
        div()
            .id(SharedString::from(format!("conversation-run-{first_id}")))
            .flex()
            .items_center()
            .gap(z(space::ROW))
            .min_h(z(DIM_ROW))
            .text_size(z(tokens::text::DETAIL))
            .text_color(c("dim"))
            .when(fold.is_some(), |d| d.cursor_pointer().hover(|s| s.text_color(c("foreground"))).on_click(cx.listener(move |this, _, _, cx| this.toggle_run(&toggle_id, cx))))
            // The chevron keeps its room, so the words stay where they were while the run was live.
            .child(div().debug_selector(move || chevron).flex_none().when(fold.is_none(), |d| d.invisible()).child(ui::icon(
                if fold == Some(true) { Icon::ChevronDown } else { Icon::ChevronRight },
                sidebar_icons::CHEVRON,
                c("dim"),
            )))
            .when(outlives_turn, |d| d.child(ui::status_mark(AgentStatus::Working, sidebar_icons::ROW_ICON)))
            .child(words)
            .when(line.failed > 0, |d| d.child(div().flex_none().text_color(ui::danger()).child(format!("{} failed", line.failed))))
            .into_any_element()
    }

    /// Opens or closes the run starting at item `first_id` and remeasures every row of it.
    fn toggle_run(&mut self, first_id: &str, cx: &mut Context<Self>) {
        let key = run_key(first_id);
        if !self.open.remove(&key) {
            self.open.insert(key);
        }
        self.transcripts.folds_changed();
        let run = daemon::with_conversation(&self.session, &self.agent, |c| c.and_then(|c| c.items.iter().position(|i| i["id"] == first_id).map(|ix| run_bounds(&c.items, ix))));
        if let Some(run) = run {
            self.list.remeasure_items(run);
        }
        cx.notify();
    }

    /// The space either side of the conversation's centred column (settings.json `conversation.width`).
    fn lane_padding(&self) -> Pixels {
        crate::markdown::reader::side_padding(self.pane_width.get(), z(crate::markdown::reader::conversation_settings().width), z(LANE_MARGIN))
    }

    /// Whether the jump button shows: the person read more than a pane's height up (Hayden, t-8vysblc4), or new
    /// items arrived below while they read. The list's own `is_scrolled_to_end` knows nothing until it measured every
    /// row, which a long conversation never does, so the distance comes from the rows it measured: the ones below the
    /// view were measured on the way up.
    fn jump_wanted(&self) -> bool {
        if self.list.is_following_tail() {
            return false;
        }
        let below = self.below_view();
        below > self.list.viewport_bounds().size.height || (self.unseen > 0 && below > px(0.0))
    }

    /// How much of the measured feed is under the view.
    fn below_view(&self) -> Pixels {
        self.list.max_offset_for_scrollbar().y + self.list.scroll_px_offset_for_scrollbar().y
    }

    /// `conversation.scroll`: `pages` moves by the pane's height (negative goes up, as `terminal.scroll`), `to: "bottom"`
    /// jumps to the latest as the jump button does, and `previous_message` and `next_message` go to the person's
    /// message before or after the one the feed is at, as Alt+Up and Alt+Down do.
    pub fn scroll_act(&mut self, a: &Value, cx: &mut Context<Self>) -> Result<Value, String> {
        if a["to"] == "bottom" {
            self.jump_to_latest(cx);
        } else if a["to"] == "previous_message" || a["to"] == "next_message" {
            self.step_message(a["to"] == "previous_message", cx);
        } else if let Some(pages) = a["pages"].as_f64() {
            self.tracker.forget_jump();
            self.list.scroll_by(self.list.viewport_bounds().size.height * pages as f32);
            cx.notify();
        } else {
            return Err("conversation.scroll: give pages or to: \"bottom\", \"previous_message\" or \"next_message\"".to_owned());
        }
        Ok(json!({ "following": self.list.is_following_tail() }))
    }

    fn jump_to_latest(&mut self, cx: &mut Context<Self>) {
        self.tracker.forget_jump();
        self.transcripts.forget_pick();
        self.list.set_follow_mode(FollowMode::Tail);
        self.unseen = 0;
        cx.notify();
    }

    fn show_first_ask(&mut self, cx: &mut Context<Self>) {
        self.jump_to_latest(cx);
        if self.asks.read(cx).len() > 1 {
            // The end can show only the last card of several.
            self.list.scroll_to(ListOffset { item_ix: self.seen_items.len(), offset_in_item: px(0.0) });
        }
    }

    /// A failed first read tries again on the next news, and so does a conversation that lost events (`Conversation::stale`):
    /// without the read, a turn whose end was lost would show as working for good.
    fn read_again(&self) -> bool {
        if self.guest.is_some() {
            return false;
        }
        match self.load {
            ui::Load::Failed(_) => true,
            ui::Load::Loading => false,
            _ => daemon::conversation_stale(&self.session, &self.agent),
        }
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        if cfg!(test) || self.session.is_empty() {
            return;
        }
        self.load = ui::Load::Loading;
        let (session, agent) = self.key();
        let params = self.params(json!({}));
        daemon::begin_conversation_read(&session, &agent);
        cx.spawn(async move |this, cx| {
            let shown = cx.background_executor().spawn(async move { daemon::call("conversation.show", params) }).await;
            let shown = match shown {
                Ok(reply) => Ok(daemon::set_conversation(&session, &agent, reply)),
                Err(e) => {
                    daemon::abandon_conversation_read(&session, &agent);
                    Err(e.message)
                }
            };
            let _ = this.update(cx, |this, cx| {
                this.load = ui::Load::from_result(shown);
                this.sync_list();
                cx.notify();
            });
        })
        .detach();
    }

    /// The session and the agent this pane shows the conversation of.
    pub(crate) fn key(&self) -> (String, String) {
        (self.session.clone(), self.agent.clone())
    }

    /// `params` with the session and agent that every `conversation.*` call names.
    fn params(&self, mut params: Value) -> Value {
        params["session"] = json!(self.session);
        params["agent"] = json!(self.agent);
        params
    }

    /// Calls a `conversation.*` op off the main thread; it answers the conversation's view.
    fn call(&mut self, method: &'static str, params: Value, cx: &mut Context<Self>) {
        #[cfg(test)]
        if method == "conversation.subagent_stop" {
            tests::STOPS_SENT.with_borrow_mut(|sent| sent.push(params.clone()));
        }
        self.call_for(method, params, None, cx);
    }

    /// Like `call`, for an action on one transcript row: the row counts as busy until the daemon answers, and an
    /// answer that the row is gone is no error, because the daemon already dealt with it.
    fn call_for(&mut self, method: &'static str, params: Value, row: Option<String>, cx: &mut Context<Self>) {
        let params = self.params(params);
        cx.spawn(async move |this, cx| {
            let reply = cx.background_executor().spawn(async move { daemon::call(method, params) }).await;
            let _ = this.update(cx, |this, cx| {
                let Some(row) = row else { return this.take_reply(reply, cx) };
                this.resolving.remove(&row);
                match reply {
                    Err(e) if e.data.kind == ErrorKind::NotFound => cx.notify(),
                    reply => this.take_reply(reply, cx),
                }
            });
        })
        .detach();
    }

    fn take_reply(&mut self, reply: Result<Value, RpcError>, cx: &mut Context<Self>) {
        match reply {
            Ok(reply) => {
                daemon::update_conversation_view(&self.session, &self.agent, reply);
                self.sync_list();
                self.error = None;
            }
            Err(e) => self.error = failure_notice(&e),
        }
        cx.notify();
    }

    /// How many of the person's messages in the chat hold these words.
    fn times_shown(&self, message: &str) -> usize {
        daemon::with_conversation(&self.session, &self.agent, |c| {
            c.map_or(0, |c| c.items.iter().filter(|item| item["kind"] == "user" && item["text"].as_str().is_some_and(|text| text.contains(message))).count())
        })
    }

    fn follow_daemon(&mut self, cx: &mut Context<Self>) {
        if self.read_again() {
            self.load(cx);
        }
        let moved = self.sync_list();
        if moved {
            self.clear_timeout_notice();
        }
        if moved | self.close_empty_widgets() | self.sync_name() | self.sync_share() | self.sync_proposals(cx) {
            cx.notify();
        }
    }

    fn clear_timeout_notice(&mut self) {
        if self.error.as_deref() == Some(NO_ANSWER_NOTICE) {
            self.error = None;
        }
    }

    /// Marks a not-sent row busy. False when it already is, so a second click does nothing.
    fn begin_row_action(&mut self, row: &str) -> bool {
        self.resolving.insert(row.to_owned())
    }

    fn send_again(&mut self, row: &str, not_sent: &Value, cx: &mut Context<Self>) {
        if self.begin_row_action(row) {
            self.call_for("conversation.send", send_again_params(row, not_sent), Some(row.to_owned()), cx);
            cx.notify();
        }
    }

    fn dismiss_not_sent(&mut self, row: &str, cx: &mut Context<Self>) {
        if self.begin_row_action(row) {
            self.call_for("conversation.dismiss", json!({ "item": row }), Some(row.to_owned()), cx);
            cx.notify();
        }
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let field = self.composer.read(cx);
        let message = crate::tasks_view::without_newline_before(&field.value(), field.cursor()).trim().to_owned();
        if message.is_empty() && self.files.is_empty() && self.quotes.is_empty() {
            return;
        }
        self.history.reset();
        self.stop_typing(cx);
        if let Some(command) = shell_command(&message) {
            let with = if !self.files.is_empty() { Some("files") } else { (!self.quotes.is_empty()).then_some("quotes") };
            if let Some(with) = with {
                self.error = Some(format!("A ! command runs without {with}. Remove them, or take out the ! to send them to the agent."));
                cx.notify();
                return;
            }
            let command = command.to_owned();
            self.composer.update(cx, |s, cx| s.set_value("", window, cx));
            self.keep_draft(cx);
            self.call("conversation.shell", json!({ "command": command }), cx);
            return;
        }
        // With quotes the message opens with them, so the agent never reads it as a command.
        let quoting = !self.quotes.is_empty();
        if !quoting && let Some(command) = daemon::with_conversation(&self.session, &self.agent, |c| c.and_then(|c| completions::terminal_command(&c.view["commands"], &message))) {
            self.composer.update(cx, |s, cx| s.set_value("", window, cx));
            self.keep_draft(cx);
            cx.emit(ConversationViewEvent::ToTerminal(Some(command)));
            return;
        }
        let unknown = daemon::with_conversation(&self.session, &self.agent, |c| c.and_then(|c| completions::unknown_command(&c.view["commands"], &message)));
        if let Some(command) = unknown.filter(|_| !quoting && self.unknown_warned.as_deref() != Some(message.as_str())) {
            self.error = Some(format!("The agent has no {command} command here, so it would read it as a message. Send it again to do that."));
            self.unknown_warned = Some(message);
            cx.notify();
            return;
        }
        self.unknown_warned = None;
        let quoted = self.take_quotes(cx);
        self.composer.update(cx, |s, cx| s.set_value("", window, cx));
        let paths: Vec<std::path::PathBuf> = self.files.take().into_iter().map(|chip| chip.path).collect();
        self.file_thumbs.clear();
        self.keep_draft(cx);
        self.send_with_files(message, quoted, paths, window, cx);
    }

    /// Sends the files to the session's machine one by one, then the quotes and the typed text with the files' paths
    /// there. A failure puts the text, the quote cards and the chips back, so nothing the person wrote or picked is
    /// lost, unless the chat has the message.
    fn send_with_files(&mut self, typed: String, quoted: Vec<(String, String)>, paths: Vec<std::path::PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let message = quotes::message(&quoted, &typed);
        let session = self.session.clone();
        let shown_before = self.times_shown(&message);
        let base = self.params(json!({}));
        let saving: Vec<_> = paths.iter().filter_map(|path| self.saving.get(path).cloned()).collect();
        let there = self.queue.there.clone();
        cx.spawn_in(window, async move |this, cx| {
            let reply = cx
                .background_executor()
                .spawn({
                    let (session, message, paths) = (session.clone(), message.clone(), paths.clone());
                    async move {
                        for saved in saving {
                            let _ = saved.recv().await;
                        }
                        let uploaded = queue::upload_all(&session, &paths, &there)?;
                        let mut params = attach::send_params(&message, &uploaded);
                        params["session"] = base["session"].clone();
                        for field in ["agent", "terminal"] {
                            if let Some(name) = base.get(field) {
                                params[field] = name.clone();
                            }
                        }
                        queue::call("conversation.send", params)
                    }
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                let shown = this.times_shown(&message) > shown_before;
                if reply.as_ref().is_err_and(|e| words_are_lost(e, shown)) {
                    this.restore(typed, quoted, paths, window, cx);
                }
                this.take_reply(reply, cx);
            });
        })
        .detach();
    }

    fn restore(&mut self, typed: String, quoted: Vec<(String, String)>, paths: Vec<std::path::PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        if self.composer.read(cx).value().is_empty() {
            self.composer.update(cx, |s, cx| s.set_value(typed, window, cx));
        }
        for (text, comment) in quoted {
            self.add_quote(text, comment, window, cx);
        }
        self.keep_files(paths, cx);
    }

    fn keep_draft(&self, cx: &App) {
        let text = self.history.unsent(&self.composer.read(cx).value()).to_owned();
        let files = self.files.iter().map(|chip| chip.path.clone()).collect();
        let quotes = self.quotes.iter().map(|q| draft::Quote { text: q.text.clone(), comment: q.comment.read(cx).value().to_string() }).collect();
        draft::keep(self.draft_file.clone(), draft::Draft { text, files, quotes });
    }

    /// Brings back what this conversation's composer held when the app last ended (t-xmx7ziu9), unless the person
    /// started on something new meanwhile. A file that is gone loses its chip, as a dropped one does.
    fn load_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let path = self.draft_file.clone();
        cx.spawn_in(window, async move |this, cx| {
            let kept = cx.background_executor().spawn(async move { draft::load(&path) }).await;
            if kept.is_empty() {
                return;
            }
            let _ = this.update_in(cx, |this, window, cx| {
                if !this.composer.read(cx).value().is_empty() || !this.files.is_empty() || !this.quotes.is_empty() {
                    return;
                }
                let end = kept.text.len();
                this.composer.update(cx, |s, cx| {
                    s.set_value(kept.text, window, cx);
                    s.set_selected_range(end..end, cx);
                });
                this.composer_changed(cx);
                for quote in kept.quotes {
                    this.add_quote(quote.text, quote.comment, window, cx);
                }
                this.attach(kept.files, cx).detach();
                cx.notify();
            });
        })
        .detach();
    }

    /// A selection settled in reply `reply`, or went: the Quote button floats at its end while there is one. A
    /// selection that goes in another reply leaves the button alone.
    fn reply_selected(&mut self, reply: &str, markdown: &str, selection: Option<&gpui_base::TextViewSelection>, cx: &mut Context<Self>) {
        if self.guest.is_some() {
            return;
        }
        let pick = selection.and_then(|selection| {
            let at = selection.position?;
            let above = selection.anchor.is_some_and(|anchor| at.y < anchor.y - z(4.0));
            Some(QuotePick { reply: reply.to_owned(), text: quotes::picked(markdown, selection)?, at, scroll: self.list.scroll_px_offset_for_scrollbar(), above })
        });
        if pick.is_some() || self.quote_pick.as_ref().is_some_and(|p| p.reply == reply) {
            self.quote_pick = pick;
            cx.notify();
        }
    }

    /// Where the Quote button floats now: where the selection ended, moved as the feed scrolled since, while that
    /// is still in the feed.
    fn quote_pick_point(&self) -> Option<Point<Pixels>> {
        let pick = self.quote_pick.as_ref()?;
        let at = pick.at + (self.list.scroll_px_offset_for_scrollbar() - pick.scroll);
        self.feed_bounds.get().contains(&at).then_some(at)
    }

    fn quote_pick_button(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let above = self.quote_pick.as_ref()?.above;
        let at = self.quote_pick_point().filter(|_| self.writable())?;
        let float = ui::selection_button::Float { id: "conversation-quote-pick", icon: Icon::Chat, label: "Quote", tip: "Quote the selected text in your message" };
        Some(ui::selection_button::button(float, at, above, cx.listener(|this, _, window, cx| this.quote_picked(window, cx))))
    }

    /// The Quote button: the selection goes into the composer as a card, and the keyboard into its comment.
    fn quote_picked(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pick) = self.quote_pick.take() else { return };
        let comment = self.add_quote(pick.text, String::new(), window, cx);
        let focus = comment.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
    }

    /// Adds a quote card to the composer and answers its comment field. Enter in the comment goes on to the message.
    fn add_quote(&mut self, text: String, comment: String, window: &mut Window, cx: &mut Context<Self>) -> Entity<InputState> {
        let field = cx.new(|cx| InputState::new(window, cx).placeholder("Add a comment"));
        if !comment.is_empty() {
            field.update(cx, |s, cx| s.set_value(comment, window, cx));
        }
        let changed = cx.subscribe_in(&field, window, |this, _, event: &InputEvent, window, cx| match event {
            InputEvent::Change => this.keep_draft(cx),
            InputEvent::PressEnter { .. } => {
                let focus = this.composer.read(cx).focus_handle(cx);
                window.focus(&focus, cx);
            }
            _ => {}
        });
        self.quotes.push(QuoteCard { text, comment: field.clone(), _changed: changed });
        self.keep_draft(cx);
        cx.notify();
        field
    }

    fn remove_quote(&mut self, at: usize, cx: &mut Context<Self>) {
        if at < self.quotes.len() {
            self.quotes.remove(at);
            self.keep_draft(cx);
            cx.notify();
        }
    }

    /// Empties the quote cards, answering each quote with its comment.
    fn take_quotes(&mut self, cx: &App) -> Vec<(String, String)> {
        std::mem::take(&mut self.quotes).into_iter().map(|q| (q.text, q.comment.read(cx).value().to_string())).collect()
    }

    /// `conversation.quote`: puts `text` in the composer as a quote card, with `comment` under it when given.
    pub fn quote_act(&mut self, a: &Value, window: &mut Window, cx: &mut Context<Self>) -> Result<Value, String> {
        if !self.writable() {
            return Err("this pane shows the agent's terminal, so it takes no message: switch it to the conversation first".to_owned());
        }
        let text = a["text"].as_str().map(str::trim).filter(|t| !t.is_empty()).ok_or("conversation.quote takes text to quote")?;
        self.add_quote(text.to_owned(), a["comment"].as_str().unwrap_or_default().trim().to_owned(), window, cx);
        Ok(json!({ "quotes": self.quotes.len() }))
    }

    fn quote_cards(&self, cx: &mut Context<Self>) -> Option<Div> {
        if self.quotes.is_empty() {
            return None;
        }
        let cards: Vec<AnyElement> = self.quotes.iter().enumerate().map(|(ix, q)| quote_card(ix, &q.text, &q.comment, cx.listener(move |this, _, _, cx| this.remove_quote(ix, cx)))).collect();
        Some(div().flex().flex_col().gap(z(space::TIGHT)).children(cards))
    }

    /// Adds files the person picked, dropped or pasted as chips; one that cannot be attached says why above the composer.
    fn add_files(&mut self, paths: Vec<std::path::PathBuf>, cx: &mut Context<Self>) {
        let checked = self.attach(paths, cx);
        cx.spawn(async move |this, cx| {
            let refused = refusals(&checked.await);
            if !refused.is_empty() {
                let _ = this.update(cx, |this, cx| {
                    this.error = Some(refused.join("; "));
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// The keyboard target when its pane takes focus: the composer, so typing goes to the agent at once, as in a
    /// terminal pane (t-5n7d6saf).
    pub fn focus_target(&self, cx: &App) -> FocusHandle {
        self.composer.read(cx).focus_handle(cx)
    }

    /// `conversation.question`: a key for the waiting question card, as an empty composer passes it, or the shown
    /// question's Other text. Fails when no question waits.
    pub fn question_act(&mut self, a: &Value, window: &mut Window, cx: &mut Context<Self>) -> Result<Value, String> {
        let Some(card) = self.waiting_card(cx) else { return Err("no question is waiting in this conversation".to_owned()) };
        if let Some(text) = a["other"].as_str() {
            card.update(cx, |card, cx| card.type_other(text, window, cx))?;
            return Ok(json!({ "taken": true }));
        }
        let key = a["key"].as_str().ok_or("conversation.question takes key or other")?;
        let (shift, name) = match key.strip_prefix("shift-") {
            Some(name) => (true, name),
            None => (false, key),
        };
        let keystroke = Keystroke { modifiers: Modifiers { shift, ..Modifiers::default() }, key: name.to_owned(), ..Keystroke::default() };
        Ok(json!({ "taken": card.update(cx, |card, cx| card.key(&keystroke, window, cx)) }))
    }

    #[cfg(test)]
    pub fn image_loaded(&self, id: &str) -> Option<&crate::conversation_image::Loaded> {
        self.images.get(id)
    }

    #[cfg(test)]
    pub fn holds_file(&self, path: &std::path::Path) -> bool {
        self.files.holds(path)
    }

    #[cfg(test)]
    pub fn finding(&self) -> bool {
        self.find.open
    }

    /// Adds the files as chips at once and then looks at them, since a dropped file can be on a disk that answers late. One
    /// that cannot be attached loses its chip. Answers how many stay (`attached`) and why the rest did not (`refused`).
    pub fn attach(&mut self, paths: Vec<std::path::PathBuf>, cx: &mut Context<Self>) -> Task<Value> {
        let held: Vec<bool> = paths.iter().map(|path| self.files.holds(path)).collect();
        self.keep_files(paths.clone(), cx);
        cx.spawn(async move |this, cx| {
            let checked = cx.background_executor().spawn(async move { paths.into_iter().map(|path| (attach::check(&path), path)).collect::<Vec<_>>() }).await;
            let (mut attached, mut refused) = (std::collections::BTreeSet::new(), Vec::new());
            for ((check, path), held) in checked.into_iter().zip(held) {
                match check {
                    Ok(()) if held => {}
                    Ok(()) => _ = attached.insert(path),
                    Err(why) => {
                        refused.push(why);
                        if !held {
                            let _ = this.update(cx, |this, cx| this.forget_file(&path, cx));
                        }
                    }
                }
            }
            json!({ "attached": attached.len(), "refused": refused })
        })
    }

    fn forget_file(&mut self, path: &std::path::Path, cx: &mut Context<Self>) {
        let at = self.files.iter().position(|chip| chip.path == path);
        if let Some(at) = at {
            self.remove_file(at, cx);
        }
    }

    fn keep_files(&mut self, paths: Vec<std::path::PathBuf>, cx: &mut Context<Self>) {
        let fresh: Vec<_> = paths.iter().filter(|p| !self.files.holds(p) && attach::is_image(p)).cloned().collect();
        self.files.add(paths);
        for path in fresh {
            self.load_thumbnail(path, cx);
        }
        self.keep_draft(cx);
        cx.notify();
    }

    /// Decodes an image chip's picture off the main thread. A chip removed meanwhile drops the result.
    fn load_thumbnail(&mut self, path: std::path::PathBuf, cx: &mut Context<Self>) {
        self.file_thumbs.insert(path.clone(), crate::conversation_image::Loaded::Loading);
        cx.spawn(async move |this, cx| {
            let decoded = cx
                .background_executor()
                .spawn({
                    let path = path.clone();
                    async move { attach::thumbnail(&path) }
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.files.holds(&path) {
                    this.file_thumbs.insert(path, decoded.map_or(crate::conversation_image::Loaded::Failed, crate::conversation_image::Loaded::Ready));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn remove_file(&mut self, at: usize, cx: &mut Context<Self>) {
        if let Some(chip) = self.files.remove(at) {
            self.file_thumbs.remove(&chip.path);
            self.keep_draft(cx);
            cx.notify();
        }
    }

    /// Backspace in an empty composer takes the last chip. Whether there was one.
    fn drop_last_file(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(chip) = self.files.pop() else { return false };
        self.file_thumbs.remove(&chip.path);
        self.keep_draft(cx);
        cx.notify();
        true
    }

    fn writable(&self) -> bool {
        daemon::with_conversation(&self.session, &self.agent, |c| c.is_some_and(|c| writable(&c.view)))
    }

    /// The file picker of the `+` button.
    fn pick_files(&mut self, cx: &mut Context<Self>) {
        if !self.writable() {
            return;
        }
        let picked = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: true, prompt: Some("Attach".into()) });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let _ = this.update(cx, |this, cx| this.add_files(paths, cx));
        })
        .detach();
    }

    /// Cmd+V with copied files or an image on the clipboard makes chips. Whether it took the paste: text goes on to the
    /// composer. A pasted image is written to a file of the app's own first, so it is a file like any other.
    fn paste_files(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.writable() {
            return false;
        }
        let Some(item) = cx.read_from_clipboard() else { return false };
        if let Some(paths) = crate::terminal::copied_files(&item) {
            self.add_files(paths, cx);
            return true;
        }
        let Some(image) = item.text().is_none().then(|| crate::terminal::pasted_image(item)).flatten() else { return false };
        let path = attach::pasted_image_path(&image);
        let (writing, saved) = async_channel::bounded(1);
        self.saving.insert(path.clone(), saved);
        self.files.add([path.clone()]);
        self.keep_draft(cx);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let written = cx
                .background_executor()
                .spawn({
                    let path = path.clone();
                    async move { attach::stash_pasted_image(&image, &path) }
                })
                .await;
            drop(writing);
            let _ = this.update(cx, |this, cx| {
                this.saving.remove(&path);
                match written {
                    Ok(()) if this.files.holds(&path) && attach::is_image(&path) => this.load_thumbnail(path, cx),
                    Ok(()) => {}
                    Err(e) => {
                        this.forget_file(&path, cx);
                        this.error = Some(format!("The pasted image could not be saved: {e}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        true
    }

    /// Opens or closes the part `key` of item `id` (a tool row, an event, a paste) and remeasures that item's row.
    /// The scroll of the capped card `key`, made on its first draw.
    fn scroll(&self, key: &str) -> ScrollHandle {
        self.scrolls.borrow_mut().entry(key.to_owned()).or_default().clone()
    }

    fn toggle(&mut self, id: &str, key: &str, cx: &mut Context<Self>) {
        if !self.open.remove(key) {
            self.open.insert(key.to_owned());
        }
        self.transcripts.folds_changed();
        // An item of a subagent's transcript sits in the row of the subagent's call.
        let id = session_info::call_of(id);
        // The whole run: a subagent call's records are rows of their own below it.
        if let Some(run) = daemon::with_conversation(&self.session, &self.agent, |c| c.and_then(|c| c.items.iter().position(|i| i["id"] == id).map(|ix| run_bounds(&c.items, ix)))) {
            self.list.remeasure_items(run);
        }
        cx.notify();
    }

    /// Under a message the agent never read: why, and the two things to do about it. The buttons fade while a click
    /// is on its way and keep their place.
    fn not_sent_row(&self, id: &str, not_sent: &Value, cx: &mut Context<Self>) -> AnyElement {
        let busy = self.resolving.contains(id);
        let reason = not_sent["reason"].as_str().unwrap_or_default();
        let hint = not_sent["hint"].as_str().map(str::to_owned);
        let (again, dismiss) = (not_sent.clone(), id.to_owned());
        let row = id.to_owned();
        div()
            .id(SharedString::from(format!("conversation-not-sent-{id}")))
            .debug_selector({
                let selector = format!("conversation-not-sent-{id}");
                move || selector.clone()
            })
            .flex()
            .flex_wrap()
            .items_center()
            .justify_end()
            .gap(z(space::STACK))
            .child(
                div()
                    .id(SharedString::from(format!("conversation-not-sent-reason-{id}")))
                    .text_size(z(tokens::text::DETAIL))
                    .text_color(ui::danger())
                    .when_some(hint, |d, hint| d.tooltip(ui::tip(hint)))
                    .child(format!("Not sent: {reason}")),
            )
            .child(
                div()
                    .debug_selector({
                        let selector = format!("conversation-send-again-{id}");
                        move || selector.clone()
                    })
                    .child(
                        Button::new(SharedString::from(format!("conversation-send-again-{id}")), "Send again", ButtonKind::Secondary)
                            .compact()
                            .disabled(busy)
                            .on_click(cx.listener(move |this, _, _, cx| this.send_again(&row, &again, cx))),
                    ),
            )
            .child(
                div()
                    .debug_selector({
                        let selector = format!("conversation-dismiss-{id}");
                        move || selector.clone()
                    })
                    .child(
                        Button::new(SharedString::from(format!("conversation-dismiss-{id}")), "Dismiss", ButtonKind::Secondary)
                            .compact()
                            .disabled(busy)
                            .on_click(cx.listener(move |this, _, _, cx| this.dismiss_not_sent(&dismiss, cx))),
                    ),
            )
            .into_any_element()
    }

    fn render_item(&mut self, item: &Value, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let id = text_owned(item, "id");
        let images = item["images"].as_array().cloned().unwrap_or_default();
        match item["kind"].as_str().unwrap_or_default() {
            "user" => {
                let segments = bubble_segments(&text_owned(item, "text"));
                div()
                    .flex()
                    .flex_col()
                    .items_end()
                    .gap(z(space::STACK))
                    .children(self.sender_line(&id))
                    .when(!images.is_empty(), |d| d.child(self.thumbnails(&id, &images, cx)))
                    .when(!segments.is_empty(), |d| d.child(self.bubble(&id, segments, window, cx)))
                    .children(self.approval_caption(&id))
                    .children(item.get("not_sent").filter(|n| n.is_object()).map(|not_sent| self.not_sent_row(&id, not_sent, cx)))
                    .into_any_element()
            }
            "event" => self.render_event(&id, item, cx),
            "assistant" => self.render_reply(&id, text_owned(item, "text"), window, cx),
            "thinking" | "tool" => match asked_line(item) {
                Some(line) => self.render_asked(&id, line, item, window, cx),
                None => self.render_card(item, window, cx),
            },
            _ => div().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(text_owned(item, "text")).into_any_element(),
        }
    }

    /// Where the agent asked and went on: one dim row that opens to the call.
    fn render_asked(&mut self, id: &str, line: String, item: &Value, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let key = format!("{id}\u{0}asked");
        let open = self.open.contains(&key);
        let (item_id, selector) = (id.to_owned(), format!("conversation-asked-{id}"));
        let row = div()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector)
            .flex()
            .items_center()
            .gap(z(space::ROW))
            .min_h(z(DIM_ROW))
            .cursor_pointer()
            .text_size(z(tokens::text::DETAIL))
            .text_color(c("dim"))
            .hover(|s| s.text_color(c("foreground")))
            .on_click(cx.listener(move |this, _, _, cx| this.toggle(&item_id, &key, cx)))
            .child(ui::icon(if open { Icon::ChevronDown } else { Icon::ChevronRight }, sidebar_icons::CHEVRON, c("dim")))
            .child(ui::icon(Icon::Message, sidebar_icons::ROW_ICON, c("dim")))
            .child(div().flex_1().min_w_0().truncate().child(line));
        let call = open.then(|| div().pl(z(RUN_INSET)).child(self.render_card(item, window, cx)));
        div().flex().flex_col().gap(z(space::TIGHT)).child(row).children(call).into_any_element()
    }

    /// The machine the session runs on, `None` for this computer: its links name that machine's ports.
    fn machine(&self) -> Option<String> {
        crate::address::machine(&self.session).map(str::to_owned)
    }

    fn link_context(&self, body: crate::markdown::Body, cx: &Context<Self>) -> crate::markdown::Body {
        let view = cx.entity().downgrade();
        body.from_machine(self.machine()).on_drive_link(move |link, cx| {
            let _ = view.update(cx, |_, cx| cx.emit(ConversationViewEvent::OpenDrive(link)));
        })
    }

    /// The agent's reply, with its copy actions on a row of their own under it: the Markdown as written, and plain
    /// text. The row keeps its room at rest and only fades in, on hover or when Tab reaches one of its buttons, so it
    /// never covers the reply's words and showing it moves nothing.
    fn render_reply(&self, id: &str, markdown: String, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let plain = markdown_to_plain(&markdown);
        let this = cx.entity().downgrade();
        let (reply, source) = (id.to_owned(), markdown.clone());
        let body = self
            .link_context(crate::markdown::Body::new(format!("conversation-answer-{id}"), markdown.clone()), cx)
            .long_form(crate::markdown::reader::settings_for(crate::markdown::reader::Surface::Conversation))
            .find(self.body_find(id, 0))
            .on_selection_change(move |selection, _, cx| {
                let _ = this.update(cx, |view, cx| view.reply_selected(&reply, &source, selection, cx));
            });
        let [copy_focus, plain_focus] = self.reply_focus.borrow_mut().entry(id.to_owned()).or_insert_with(|| [cx.focus_handle().tab_stop(true), cx.focus_handle().tab_stop(true)]).clone();
        let focused = copy_focus.is_focused(window) || plain_focus.is_focused(window);
        let copy = ui::copy_button::copy_button(format!("reply-{id}"), markdown.into(), window, cx)
            .track_focus(&copy_focus)
            .focus_visible(|s| s.bg(c("hover")))
            .role(gpui::Role::Button)
            .aria_label("Copy reply as Markdown");
        let plain_button = div()
            .id(SharedString::from(format!("conversation-copy-plain-{id}")))
            .debug_selector({
                let selector = format!("conversation-copy-plain-{id}");
                move || selector.clone()
            })
            .track_focus(&plain_focus)
            .role(gpui::Role::Button)
            .aria_label("Copy reply as plain text")
            .flex()
            .flex_none()
            .items_center()
            .h(z(REPLY_ACTIONS))
            .px(z(6.0))
            .rounded(z(tokens::radius::MD))
            .cursor_pointer()
            .text_size(z(tokens::text::DETAIL))
            .text_color(c("muted"))
            .hover(|s| s.bg(c("hover")))
            .focus_visible(|s| s.bg(c("hover")))
            .tooltip(ui::tip("Copy as plain text"))
            .on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(plain.clone())))
            .child("Plain text");
        let row = div()
            .id(SharedString::from(format!("conversation-reply-actions-{id}")))
            .flex()
            .items_center()
            .gap(z(space::HAIR))
            .h(z(REPLY_ACTIONS))
            .mt(z(space::TIGHT))
            // The copy icon sits centred in its square: pull the square out so the icon lines up with the text's edge.
            .ml(z(-5.0));
        let row = if focused { row } else { ui::hover_only(row, REPLY_GROUP) }.child(copy).child(plain_button);
        let answer = div().debug_selector({
            let selector = format!("conversation-answer-{id}");
            move || selector.clone()
        });
        div().w_full().flex().flex_col().group(REPLY_GROUP).child(answer.child(body)).child(row).into_any_element()
    }

    /// How wide the bubble's text needs to be, or `None` for as wide as the lane allows (an open paste).
    /// Markdown paragraphs fill their parent, so a short message would stretch its bubble without this.
    fn bubble_width(&self, id: &str, segments: &[Segment], text_size: f32, window: &mut Window) -> Option<Pixels> {
        let prose = window.text_style().font();
        let code = font(ui::mono());
        let measure = |line: &str, mono: bool| -> f32 {
            let (font, size) = if mono { (code.clone(), text_size * crate::markdown::typography::CODE_SCALE) } else { (prose.clone(), text_size) };
            let run = TextRun { len: line.len(), font, color: Hsla::default(), background_color: None, underline: None, strikethrough: None };
            f32::from(window.text_system().shape_line(line.to_owned().into(), z(size), &[run], None).width())
        };
        let mut widest: f32 = 0.0;
        let mut pastes = 0;
        for segment in segments {
            match segment {
                Segment::Text(words) => widest = widest.max(words_width(words, f32::from(z(text_size)), &measure)),
                Segment::Caption(line) => widest = widest.max(measure(line, false)),
                Segment::Pasted(pasted) => {
                    pastes += 1;
                    if self.open.contains(&format!("{id}\u{0}paste{pastes}")) {
                        return None;
                    }
                    let lines = pasted.lines().count().max(1);
                    widest = widest.max(measure(&format!("Pasted text \u{b7} {lines} lines"), false) + f32::from(z(sidebar_icons::CHEVRON + space::STACK)));
                }
            }
        }
        Some(px(widest.ceil()))
    }

    /// The person's message: its words as Markdown, with each paste folded to one line that opens.
    fn bubble(&self, id: &str, segments: Vec<Segment>, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The agent's reply size and line height, so both sides of the conversation read alike.
        let reader = crate::markdown::reader::settings_for(crate::markdown::reader::Surface::Conversation);
        let width = self.bubble_width(id, &segments, reader.text_size, window);
        let (mut pastes, mut texts) = (0, 0);
        let parts: Vec<AnyElement> = segments
            .into_iter()
            .map(|segment| match segment {
                Segment::Text(words) => {
                    texts += 1;
                    let words = user_words(format!("conversation-user-{id}-{texts}"), words).find(self.body_find(id, texts - 1));
                    self.link_context(words, cx).into_any_element()
                }
                Segment::Caption(line) => div().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(line).into_any_element(),
                Segment::Pasted(pasted) => {
                    pastes += 1;
                    let key = format!("{id}\u{0}paste{pastes}");
                    let open = self.open.contains(&key);
                    let lines = pasted.lines().count().max(1);
                    let (item_id, toggle_key) = (id.to_owned(), key.clone());
                    div()
                        .flex()
                        .flex_col()
                        .gap(z(space::TIGHT))
                        .child(
                            div()
                                .id(SharedString::from(format!("conversation-paste-{key}")))
                                .flex()
                                .items_center()
                                .gap(z(space::STACK))
                                .cursor_pointer()
                                .text_size(z(tokens::text::DETAIL))
                                .text_color(c("dim"))
                                .hover(|s| s.text_color(c("foreground")))
                                .on_click(cx.listener(move |this, _, _, cx| this.toggle(&item_id, &toggle_key, cx)))
                                .child(ui::icon(if open { Icon::ChevronDown } else { Icon::ChevronRight }, sidebar_icons::CHEVRON, c("dim")))
                                .child(format!("Pasted text \u{b7} {lines} {}", if lines == 1 { "line" } else { "lines" })),
                        )
                        .when(open, |d| d.child(code_block(&key, &self.scroll(&key), &pasted)))
                        .into_any_element()
                }
            })
            .collect();
        div()
            .flex()
            .flex_col()
            .gap(z(space::STACK))
            .debug_selector({
                let selector = format!("conversation-bubble-{id}");
                move || selector.clone()
            })
            .max_w(relative(0.8))
            .when_some(width, |d, width| d.w(width + z(2.0 * BUBBLE_PAD_X)))
            .px(z(BUBBLE_PAD_X))
            .py(z(space::ROW))
            .rounded(z(tokens::radius::XL))
            .bg(c("row_step"))
            .text_size(z(reader.text_size))
            .line_height(relative(reader.line_spacing))
            .children(parts)
    }

    /// A message the agent's harness wrote (a background task's end, hook feedback, a compaction): one dim line
    /// that opens to the raw message, never a bubble of the person's.
    /// The one-line description the agent lists for skill `name`, as the command menu shows it.
    fn skill_description(&self, name: &str) -> Option<String> {
        let insert = format!("/{name}");
        daemon::with_conversation(&self.session, &self.agent, |c| {
            c.and_then(|c| {
                c.view["commands"].as_array()?.iter().find(|cmd| cmd["kind"] == "skill" && (cmd["name"] == name || cmd["insert"] == insert.as_str()))?["description"].as_str().map(str::to_owned)
            })
        })
        .filter(|d| !d.trim().is_empty())
    }

    /// A skill the person ran: its name, what they gave it and its description on one line that opens to the
    /// Markdown the agent got. Without the Markdown (a live claude stream never sends it) the row does not open.
    fn render_skill_event(&mut self, id: &str, item: &Value, cx: &mut Context<Self>) -> AnyElement {
        let typed = item["event"]["summary"].as_str().unwrap_or_default();
        let (command, args) = typed.split_once(char::is_whitespace).map_or((typed, ""), |(c, a)| (c, a.trim()));
        let name = command.trim_start_matches('/');
        let description = self.skill_description(name).unwrap_or_default();
        let markdown = text_owned(item, "text");
        let opens = !markdown.trim().is_empty();
        let open = opens && self.open.contains(id);
        let toggle_id = id.to_owned();
        let chevron = if opens {
            ui::icon(if open { Icon::ChevronDown } else { Icon::ChevronRight }, sidebar_icons::CHEVRON, c("dim")).into_any_element()
        } else {
            div().flex_none().w(z(sidebar_icons::CHEVRON)).into_any_element()
        };
        div()
            .flex()
            .flex_col()
            .gap(z(space::TIGHT))
            .child(
                div()
                    .id(SharedString::from(format!("conversation-event-{id}")))
                    .flex()
                    .items_center()
                    .gap(z(space::ROW))
                    .min_h(z(DIM_ROW))
                    .text_size(z(tokens::text::DETAIL))
                    .when(opens, |d| d.cursor_pointer().on_click(cx.listener(move |this, _, _, cx| this.toggle(&toggle_id, &toggle_id, cx))))
                    .child(chevron)
                    .child(ui::icon(Icon::Lightbulb, sidebar_icons::ROW_ICON, c("dim")))
                    .child(div().flex_none().max_w(relative(0.5)).truncate().text_color(c("muted")).child(format!("Skill  {name}")))
                    .when(!args.is_empty(), |d| d.child(div().flex_none().max_w(relative(0.3)).truncate().font_family(mono()).text_color(c("dim")).child(args.to_owned())))
                    .child(div().flex_1().min_w_0().truncate().text_color(c("dim")).child(description)),
            )
            .when(open, |d| d.child(div().pl(z(RUN_INSET)).child(skill_markdown(id, &markdown, self.machine()))))
            .into_any_element()
    }

    fn render_event(&mut self, id: &str, item: &Value, cx: &mut Context<Self>) -> AnyElement {
        let event = &item["event"];
        if event["kind"] == "skill" {
            return self.render_skill_event(id, item, cx);
        }
        if event["kind"] == "interrupted" {
            let words = event["summary"].as_str().filter(|s| !s.is_empty()).unwrap_or("Interrupted");
            return divider(words.to_owned()).into_any_element();
        }
        // A clear and a compaction change what the agent sees from here on, so they cross the feed as dividers.
        if event["kind"] == "cleared" {
            return divider(with_clock("Context cleared", item)).into_any_element();
        }
        if event["kind"] == "compacted" {
            let open = self.open.contains(id);
            let toggle_id = id.to_owned();
            return div()
                .flex()
                .flex_col()
                .gap(z(space::TIGHT))
                .child(
                    divider(with_clock("Compacted: earlier turns are a summary now", item))
                        .id(SharedString::from(format!("conversation-event-{id}")))
                        .cursor_pointer()
                        .hover(|s| s.text_color(c("foreground")))
                        .on_click(cx.listener(move |this, _, _, cx| this.toggle(&toggle_id, &toggle_id, cx))),
                )
                .when(open, |d| d.child(div().pl(z(RUN_INSET)).child(code_block(id, &self.scroll(id), &text_owned(item, "text")))))
                .into_any_element();
        }
        let failed = event["failed"] == true;
        let open = self.open.contains(id);
        let icon = match event["kind"].as_str().unwrap_or_default() {
            "task" if failed => Icon::Alert,
            "task" => Icon::Check,
            "hook" => Icon::Retry,
            "reminder" => Icon::Bookmark,
            "compacted" => Icon::Layers,
            "message" => Icon::Chat,
            "command" | "slash" => Icon::Terminal,
            _ => Icon::Document,
        };
        // A command that printed nothing has nothing to open.
        let opens = !text_owned(item, "text").trim().is_empty() || !item["images"].as_array().is_none_or(Vec::is_empty);
        let tone = if failed { ui::danger() } else { c("dim") };
        let toggle_id = id.to_owned();
        let images = item["images"].as_array().cloned().unwrap_or_default();
        div()
            .flex()
            .flex_col()
            .gap(z(space::TIGHT))
            .child(
                div()
                    .id(SharedString::from(format!("conversation-event-{id}")))
                    .flex()
                    .items_center()
                    .gap(z(space::ROW))
                    .min_h(z(DIM_ROW))
                    .when(opens, |d| d.cursor_pointer().on_click(cx.listener(move |this, _, _, cx| this.toggle(&toggle_id, &toggle_id, cx))))
                    .child(div().flex_none().opacity(if opens { 1.0 } else { 0.0 }).child(ui::icon(if open { Icon::ChevronDown } else { Icon::ChevronRight }, sidebar_icons::CHEVRON, c("dim"))))
                    .child(ui::icon(icon, sidebar_icons::ROW_ICON, tone))
                    .child(div().flex_1().min_w_0().truncate().text_size(z(tokens::text::DETAIL)).text_color(tone).child(event["summary"].as_str().unwrap_or_default().to_owned())),
            )
            .when(open && opens, |d| d.child(div().pl(z(RUN_INSET)).child(code_block(id, &self.scroll(id), &text_owned(item, "text")))))
            .when(!images.is_empty(), |d| d.child(div().pl(z(RUN_INSET)).child(self.thumbnails(id, &images, cx))))
            .into_any_element()
    }

    /// Image `id` as far as it has loaded; the first ask starts the load. The thumbnail's box has a fixed size, so the
    /// result only needs a redraw, not a remeasure.
    fn image_source(&self) -> crate::conversation_image::ImageOrigin {
        match &self.joined {
            Some(joined) => crate::conversation_image::ImageOrigin::Joined(joined.clone()),
            None => crate::conversation_image::ImageOrigin::Conversation { session: self.session.clone(), agent: self.agent.clone() },
        }
    }

    fn image(&mut self, id: &str, cx: &mut Context<Self>) -> crate::conversation_image::Loaded {
        if let Some(loaded) = self.images.get(id) {
            return loaded.clone();
        }
        self.images.insert(id.to_owned(), crate::conversation_image::Loaded::Loading);
        let (source, image) = (self.image_source(), id.to_owned());
        let load = cx.spawn(async move |this, cx| {
            let result = crate::conversation_image::load_soon(source, image.clone()).await;
            let _ = this.update(cx, |this, cx| {
                this.images.insert(image, result.map_or(crate::conversation_image::Loaded::Failed, crate::conversation_image::Loaded::Ready));
                cx.notify();
            });
        });
        self.image_loads.insert(id.to_owned(), load);
        crate::conversation_image::Loaded::Loading
    }

    fn forget_failed_image(&mut self, id: &str) {
        if matches!(self.images.get(id), Some(crate::conversation_image::Loaded::Failed)) {
            self.images.remove(id);
            self.image_loads.remove(id);
        }
    }

    fn thumbnails(&mut self, owner: &str, images: &[Value], cx: &mut Context<Self>) -> impl IntoElement {
        let thumbnails: Vec<AnyElement> = images.iter().enumerate().map(|(n, image)| self.thumbnail(owner, n, image, cx)).collect();
        div().flex().flex_wrap().gap(z(space::ROW)).children(thumbnails)
    }

    /// One image at a glance, with its name; a click opens it full size. An image the daemon cannot read is a chip
    /// that names its path on hover.
    fn thumbnail(&mut self, owner: &str, n: usize, image: &Value, cx: &mut Context<Self>) -> AnyElement {
        let name = text_owned(image, "name");
        let path = image["path"].as_str().map(str::to_owned);
        let tip: SharedString = path.clone().unwrap_or_else(|| name.clone()).into();
        let element_id = SharedString::from(format!("conversation-image-{owner}-{n}"));
        if image["available"] == false {
            // A guest's image turns available when the host's bytes arrive: a load that failed before must not stick.
            self.forget_failed_image(&text_owned(image, "id"));
            let look = unavailable_look(image["note"].as_str(), self.joined.is_some());
            let base = div().id(element_id).tooltip(move |_, cx| cx.new(|_| ui::Tip(tip.clone())).into());
            return match look {
                Unavailable::Chip(words) => base.child(ui::chip(words, Some(Icon::Image), ui::Tone::Neutral)).into_any_element(),
                Unavailable::Boxed(words) => {
                    let inside = match words {
                        // Words in the box, not a chip: a chip keeps one line and the box would cut the host's longer notes.
                        Some(words) => div().w_full().px(z(space::STACK)).text_center().text_size(z(tokens::text::CAPTION)).text_color(c("muted")).child(words).into_any_element(),
                        None => crate::conversation_image::element(&crate::conversation_image::Loaded::Loading, ObjectFit::Cover),
                    };
                    base.flex().flex_col().gap(z(space::TIGHT)).w(z(THUMB_WIDTH)).child(thumbnail_frame(inside)).child(thumbnail_caption(name)).into_any_element()
                }
            };
        }
        let props = crate::conversation_image::props(&self.image_source(), image);
        let loaded = self.image(&text_owned(image, "id"), cx);
        div()
            .id(element_id)
            .flex()
            .flex_col()
            .gap(z(space::TIGHT))
            .w(z(THUMB_WIDTH))
            .cursor_pointer()
            .tooltip(move |_, cx| cx.new(|_| ui::Tip(tip.clone())).into())
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(ConversationViewEvent::OpenImage(props.clone()))))
            .child(thumbnail_frame(crate::conversation_image::element(&loaded, ObjectFit::Cover)))
            .child(thumbnail_caption(name))
            .into_any_element()
    }

    /// One card of a run: a tool call or the agent's thinking. A thinking card opens to its text, dim.
    fn render_card(&mut self, item: &Value, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let id = text_owned(item, "id");
        let images = item["images"].as_array().cloned().unwrap_or_default();
        if item["kind"] == "thinking" {
            return self.render_thought(&id, item, window, cx);
        }
        let card = self.render_tool(&id, &item["tool"], window, cx);
        if images.is_empty() {
            return card;
        }
        // The images sit in the card's own row, so they come and go with the run.
        div().flex().flex_col().gap(z(space::STACK)).child(card).child(self.thumbnails(&id, &images, cx)).into_any_element()
    }

    fn render_thought(&self, id: &str, item: &Value, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let open = self.open.contains(id);
        let streaming = item["streaming"] == true;
        let title = match (streaming, duration_between([item])) {
            (false, Some(took)) => format!("Thought {took}"),
            (false, None) => "Thought".to_owned(),
            (true, _) => "Thinking".to_owned(),
        };
        let title = if streaming { running_light(title, tokens::text::DETAIL, None, c("dim"), window, cx) } else { title.into_any_element() };
        let thought = text_owned(item, "text");
        let toggle_id = id.to_owned();
        div()
            .flex()
            .flex_col()
            .gap(z(space::TIGHT))
            .child(
                div()
                    .id(SharedString::from(format!("conversation-thought-{id}")))
                    .debug_selector({
                        let selector = format!("conversation-thought-{id}");
                        move || selector
                    })
                    .flex()
                    .items_center()
                    .gap(z(space::ROW))
                    .min_h(z(DIM_ROW))
                    .cursor_pointer()
                    .text_color(c("dim"))
                    .hover(|s| s.text_color(c("foreground")))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle(&toggle_id, &toggle_id, cx)))
                    .child(ui::icon(Icon::Lightbulb, sidebar_icons::ROW_ICON, c("dim")))
                    .child(div().flex_1().min_w_0().truncate().text_size(z(tokens::text::DETAIL)).child(title)),
            )
            .when(open && !thought.trim().is_empty(), |d| d.child(div().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(thought)))
            .into_any_element()
    }

    /// The agent's questions where the turn stopped, as the one question card (t-78n6n09z). Once answered it is one dim
    /// line with the answer the tool returned.
    fn question_card(&mut self, id: &str, questions: Vec<Question>, asking: Option<String>, tool: &Value, cx: &mut Context<Self>) -> AnyElement {
        let Some(request) = asking else {
            let asked = questions.first().map_or_else(String::new, |q| q.question.clone());
            let answer = first_line(tool["output"].as_str().unwrap_or_default()).to_owned();
            let line = if answer.is_empty() { format!("Asked: {asked}") } else { format!("Asked: {asked} \u{b7} {answer}") };
            let line = match tool["answered_by"]["name"].as_str() {
                Some(name) => format!("{line} \u{b7} {}", crate::sharing::state::clean_text(name)),
                None => line,
            };
            return div()
                .flex()
                .items_center()
                .gap(z(space::ROW))
                .min_h(z(DIM_ROW))
                .px(z(8.0))
                .text_size(z(tokens::text::DETAIL))
                .text_color(c("dim"))
                .child(ui::icon(Icon::Chat, sidebar_icons::ROW_ICON, c("dim")))
                .child(div().flex_1().min_w_0().truncate().child(line))
                .into_any_element();
        };
        let has_keys = !self.later(cx).read(cx).is_open();
        let card = self.question_entity(id, &request, questions, cx);
        card.update(cx, |card, cx| card.set_armed(has_keys, cx));
        card.into_any_element()
    }

    /// The card of `request`, made on first use. Answer sends every question's answer in one `conversation.answer`, and
    /// Decline answers none: the agent learns the person chose not to answer, and its turn goes on (Stop ends it).
    fn question_entity(&mut self, item: &str, request: &str, questions: Vec<Question>, cx: &mut Context<Self>) -> Entity<QuestionCard> {
        if let Some(card) = self.questions.get(request) {
            return card.clone();
        }
        let host = self.guest.as_deref().map(crate::sharing::state::clean_text);
        let card = cx.new(|_| {
            let card = QuestionCard::new(item, questions, Place::Transcript);
            match host {
                Some(host) => card.without_own_words(format!("Only {host} can type an answer. Pick an option.")),
                None => card,
            }
        });
        let (item, asked) = (item.to_owned(), request.to_owned());
        cx.subscribe(&card, move |this, _, event: &QuestionCardEvent, cx| {
            match event {
                // Nothing is picked. The daemon takes empty answers as an answer, and a guest's as a decline.
                QuestionCardEvent::Answered(answers) if answers.merged().is_empty() => return,
                QuestionCardEvent::Answered(answers) => {
                    this.questions.remove(&asked);
                    this.answer(json!({ "request": asked, "answers": answers.merged() }), cx);
                }
                QuestionCardEvent::Declined(_) => {
                    this.questions.remove(&asked);
                    this.answer(decline_answer(&asked), cx);
                }
                QuestionCardEvent::Replied(_) | QuestionCardEvent::Resized | QuestionCardEvent::Turned { .. } => {}
            }
            this.remeasure_item(&item);
            cx.notify();
        })
        .detach();
        self.questions.insert(request.to_owned(), card.clone());
        card
    }

    /// The plan an agent asks to leave plan mode with (claude's ExitPlanMode), as a card: the plan in Markdown, then
    /// Approve, Approve and accept edits, or Keep planning with a note for the agent. Once answered the buttons give way
    /// to one dim line that says which.
    fn plan_card(&mut self, id: &str, plan: &str, asking: Option<String>, tool: &Value, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let body = crate::markdown::Body::new(format!("conversation-plan-{id}"), plan.to_owned())
            .from_machine(self.machine())
            .long_form(crate::markdown::reader::settings_for(crate::markdown::reader::Surface::Conversation));
        let card = div()
            .flex()
            .flex_col()
            .gap(z(space::CARD))
            .p(z(space::CARD))
            .rounded(z(tokens::radius::XL))
            .border_1()
            .border_color(c("border"))
            .bg(c("row_step"))
            .child(div().flex().child(ui::chip("Plan", None, ui::Tone::Neutral)))
            .child(body);
        let Some(request) = asking else {
            let outcome = match tool["status"].as_str() {
                Some("denied") => "Kept planning",
                Some("running" | "done") => "Approved",
                _ => "Waiting for the agent",
            };
            return card.child(div().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(outcome)).into_any_element();
        };
        let note = self.plan_note_field(&request, window, cx);
        let (approve, accept, keep) = (request.clone(), request.clone(), request);
        card.child(
            div()
                .flex()
                .items_center()
                .gap(z(space::ROW))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h(z(tokens::size::LIST_ROW))
                        .flex()
                        .items_center()
                        .px(z(8.0))
                        .rounded(z(tokens::radius::MD))
                        .border_1()
                        .border_color(c("border"))
                        .bg(c("canvas"))
                        .text_size(z(tokens::text::BODY))
                        .child(Input::new(&note)),
                )
                .child(
                    Button::new(SharedString::from(format!("conversation-plan-keep-{id}")), "Keep planning", ButtonKind::Secondary)
                        .compact()
                        .on_click(cx.listener(move |this, _, _, cx| this.keep_planning(&keep, cx))),
                )
                .child(Button::new(SharedString::from(format!("conversation-plan-accept-{id}")), "Approve, accept edits", ButtonKind::Secondary).compact().on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.plan_notes.remove(&accept);
                        this.call("conversation.answer", plan_answer(&accept, PlanAnswer::AcceptEdits, ""), cx);
                    },
                )))
                .child(Button::new(SharedString::from(format!("conversation-plan-approve-{id}")), "Approve", ButtonKind::Primary).compact().on_click(cx.listener(move |this, _, _, cx| {
                    this.plan_notes.remove(&approve);
                    this.call("conversation.answer", plan_answer(&approve, PlanAnswer::Approve, ""), cx);
                }))),
        )
        .into_any_element()
    }

    fn plan_note_field(&mut self, request: &str, window: &mut Window, cx: &mut Context<Self>) -> Entity<InputState> {
        if let Some(field) = self.plan_notes.get(request) {
            return field.clone();
        }
        let field = cx.new(|cx| InputState::new(window, cx).placeholder("What to change in the plan"));
        let request = request.to_owned();
        self.plan_notes.insert(request.clone(), field.clone());
        cx.subscribe(&field, move |this, _, event: &InputEvent, cx| {
            if let InputEvent::PressEnter { .. } = event {
                this.keep_planning(&request, cx);
            }
        })
        .detach();
        field
    }

    fn keep_planning(&mut self, request: &str, cx: &mut Context<Self>) {
        let note = self.plan_notes.remove(request).map(|field| field.read(cx).value().trim().to_owned()).unwrap_or_default();
        self.call("conversation.answer", plan_answer(request, PlanAnswer::KeepPlanning, &note), cx);
    }

    /// The question card waiting on the person: its item id, request and questions.
    fn open_ask(&self) -> Option<(String, String, Vec<Question>)> {
        daemon::with_conversation(&self.session, &self.agent, |c| {
            c?.items.iter().rev().find_map(|item| {
                let tool = &item["tool"];
                let request = (tool["status"] == "asking").then(|| tool["request"].as_str()).flatten()?;
                let questions = from_agent_tool(tool);
                (!questions.is_empty()).then(|| (item["id"].as_str().unwrap_or_default().to_owned(), request.to_owned(), questions))
            })
        })
    }

    /// Whether the agent waits on the person: a question, a permission or a plan in the transcript, or a `ktrl ask`.
    fn agent_waits(&self, cx: &App) -> bool {
        let asking = |item: &Value| item["tool"]["status"] == "asking";
        !self.asks.read(cx).is_empty() || daemon::with_conversation(&self.session, &self.agent, |c| c.is_some_and(|c| c.items.iter().any(asking)))
    }

    /// The card the person answers now: the open card of a question the agent does not wait on, which lies over the others, else the
    /// agent's open question, else the first `ktrl ask` the agent waits on.
    fn waiting_card(&mut self, cx: &mut Context<Self>) -> Option<Entity<QuestionCard>> {
        if let Some(card) = self.later(cx).update(cx, |later, cx| later.open_card(cx)) {
            return Some(card);
        }
        if let Some((item, request, questions)) = self.open_ask() {
            return Some(self.question_entity(&item, &request, questions, cx));
        }
        self.asks.update(cx, |asks, cx| asks.first_card(cx))
    }

    /// The waiting card's keys while the composer is empty ([`QuestionCard::key`]). Returns whether it took the key.
    fn ask_key(&mut self, keystroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let later = self.later(cx);
        let card = if later.read(cx).is_open() { later.update(cx, |later, cx| later.keyed_card(cx)) } else { self.waiting_card(cx) };
        card.is_some_and(|card| card.update(cx, |card, cx| card.key(keystroke, window, cx)))
    }

    fn remeasure_item(&mut self, id: &str) {
        let id = session_info::call_of(id);
        if let Some(ix) = daemon::with_conversation(&self.session, &self.agent, |c| c.and_then(|c| c.items.iter().position(|i| i["id"] == id))) {
            self.list.remeasure_items(ix..ix + 1);
        }
    }

    fn render_tool(&mut self, id: &str, tool: &Value, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let status = tool["status"].as_str().unwrap_or_default();
        let open = self.open.contains(id);
        let failed = matches!(status, "failed" | "denied");
        let (kind, mut title, mut hint) = tool_header(tool);
        if kind == ToolKind::Skill && hint.is_empty() {
            hint = self.skill_description(tool["input"]["skill"].as_str().unwrap_or_default()).unwrap_or_default();
        }
        // A file tool's path reads relative to the session's checkout; the full path shows on hover.
        let path = path_of(&tool["input"]);
        let full_path = (matches!(kind, ToolKind::Read | ToolKind::Write | ToolKind::Edit) && !path.is_empty()).then(|| {
            let checkout = daemon::with_sessions(|d| d.items.get(&self.session).and_then(|s| s["path"].as_str().map(str::to_owned)));
            title = title.replacen(path, &short_path(path, checkout.as_deref()), 1);
            path.to_owned()
        });
        let toggle_id = id.to_owned();
        let mark: AnyElement = match status {
            // The light on its title says it runs.
            "running" if !ui::running_light::lights(&title, cx) => ui::status_mark(AgentStatus::Working, sidebar_icons::ROW_ICON),
            "asking" => ui::status_mark(AgentStatus::Blocked, sidebar_icons::ROW_ICON),
            "failed" | "denied" => ui::icon(Icon::Close, sidebar_icons::ROW_ICON, ui::danger()).into_any_element(),
            "lost" => ui::status_mark::run_mark(crate::status::RunStatus::Cancelled, sidebar_icons::ROW_ICON),
            // A finished call is the usual case, so only the others carry a mark. Its place stays.
            _ => div().into_any_element(),
        };
        let family = is_titled_by_command(tool).then(mono);
        let title = if status == "running" { running_light(title, tokens::text::DETAIL, family.clone(), c("muted"), window, cx) } else { title.into_any_element() };
        let header = div()
            .id(SharedString::from(format!("conversation-tool-{id}")))
            .flex()
            .items_center()
            .gap(z(space::ROW))
            .min_h(z(DIM_ROW))
            .cursor_pointer()
            .text_color(c("muted"))
            .hover(|s| s.text_color(c("foreground")))
            .when_some(full_path, |d, path| d.tooltip(ui::tip(path)))
            .on_click(cx.listener(move |this, _, _, cx| this.toggle(&toggle_id, &toggle_id, cx)))
            .child(ui::icon(kind.icon(), sidebar_icons::ROW_ICON, if failed { ui::danger() } else { c("dim") }))
            .child(
                div()
                    .flex_none()
                    .max_w(relative(0.6))
                    .truncate()
                    .text_size(z(tokens::text::DETAIL))
                    .when_some(family, |d, family| d.font_family(family))
                    .when(failed, |d| d.text_color(ui::danger()))
                    .child(title),
            )
            .child(div().flex_1().min_w_0().truncate().font_family(mono()).text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(hint))
            .children(shells::row_words(tool).map(|(words, status)| {
                div()
                    .id(SharedString::from(format!("conversation-tool-shell-{id}")))
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(z(space::HAIR))
                    .px(z(6.0))
                    .rounded(z(tokens::radius::CONTROL_SM))
                    .text_size(z(tokens::text::CAPTION))
                    .text_color(c("dim"))
                    .hover(|s| s.bg(c("hover")).text_color(c("foreground")))
                    .tooltip(ui::tip("Show the conversation's background shells"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        this.open_shells(cx);
                    }))
                    .child(ui::status_mark::run_mark(status, 12.0))
                    .child(words)
            }))
            .children(self.stop_all_button(id, tool, cx))
            .child(div().flex_none().min_w(z(sidebar_icons::ROW_ICON)).child(mark));
        let asking = (status == "asking").then(|| tool["request"].as_str().map(str::to_owned)).flatten();
        let plan = plan_of(tool);
        let questions = from_agent_tool(tool);
        if let Some(host) = self.guest.clone().filter(|_| status == "asking") {
            let host = crate::sharing::state::clean_text(&host);
            let ask = tool["share_ask"].as_str().filter(|_| self.guest_answers.can).map(str::to_owned);
            let host_only = tool["host_only"].as_bool().unwrap_or(false);
            let note = ask.as_ref().and(self.guest_answers.note.clone()).map(|note| refusal_words(&note));
            let selector = format!("conversation-guest-asks-{id}");
            let frame = div().id(SharedString::from(selector.clone())).debug_selector(move || selector.clone()).flex().flex_col().gap(z(space::TIGHT));
            let refused = |d: Stateful<Div>| {
                d.when_some(note.clone(), |d, note| {
                    let at = format!("conversation-guest-refused-{id}");
                    d.child(div().id(SharedString::from(at.clone())).debug_selector(move || at.clone()).text_size(z(tokens::text::DETAIL)).text_color(ui::danger()).child(note))
                })
            };
            if let (Some(ask), None, false, false) = (&ask, &plan, questions.is_empty(), host_only) {
                let card = self.question_card(id, questions, Some(ask.clone()), tool, cx);
                return refused(frame.child(card)).into_any_element();
            }
            let has_questions = !questions.is_empty();
            let (decline, allow) = match (plan.is_some(), has_questions) {
                (true, _) => ("Keep planning", "Approve"),
                (_, true) => ("Decline", "Answer"),
                _ => ("Decline", "Allow"),
            };
            let card = if let Some(plan) = plan {
                self.plan_card(id, plan, None, tool, window, cx)
            } else if !questions.is_empty() {
                self.question_card(id, questions, None, tool, cx)
            } else {
                header.into_any_element()
            };
            let can_allow = ask.is_some() && !host_only && plan.is_none() && !has_questions;
            let words = match (&ask, host_only) {
                (Some(_), true) => format!("Only {host} can allow this. You can decline it."),
                (Some(_), false) => "You can answer this as an Editor.".to_owned(),
                (None, _) => crate::sharing::commands::who_answers(&host, self.guest_answers.level),
            };
            let (decline_ask, allow_ask) = (ask.clone(), ask.clone());
            let decline_button =
                Button::new(SharedString::from(format!("conversation-decline-{id}")), decline, ButtonKind::Secondary).compact().disabled(ask.is_none()).on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(ask) = &decline_ask {
                        this.answer(json!({ "request": ask, "allow": false }), cx);
                    }
                }));
            let allow_button =
                Button::new(SharedString::from(format!("conversation-allow-{id}")), allow, ButtonKind::Primary).compact().disabled(!can_allow).on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(ask) = allow_ask.as_ref().filter(|_| can_allow) {
                        this.answer(json!({ "request": ask, "allow": true }), cx);
                    }
                }));
            let card = if ask.is_some() { card } else { div().opacity(tokens::fade::DISABLED).child(card).into_any_element() };
            return refused(
                frame
                    .child(card)
                    .children(ask_reason(id, tool))
                    .child(div().flex().items_center().gap(z(space::ROW)).child(div().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(words)).child(decline_button).child(allow_button)),
            )
            .into_any_element();
        }
        if let Some(plan) = plan {
            return self.plan_card(id, plan, asking, tool, window, cx);
        }
        if !questions.is_empty() {
            return self.question_card(id, questions, asking, tool, cx);
        }
        let transcripts = open.then(|| self.transcripts_section(id, tool, window, cx)).flatten();
        let report = open && (transcripts.is_none() || tool["output"].as_str().is_some_and(|output| !output.is_empty()));
        div()
            .flex()
            .flex_col()
            .gap(z(space::TIGHT))
            .child(header)
            .when_some(answered_by_words(tool), |d, words| {
                let at = format!("conversation-answered-by-{id}");
                d.child(div().id(SharedString::from(at.clone())).debug_selector(move || at.clone()).px(z(8.0)).text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(words))
            })
            .when_some(asking, |d, request| {
                let (allow, decline) = (request.clone(), request);
                let allow_view = cx.entity().downgrade();
                let decline_view = allow_view.clone();
                d.children(ask_reason(id, tool)).child(
                    div()
                        .flex()
                        .items_center()
                        .gap(z(space::ROW))
                        .child(div().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child("The agent asks to run this."))
                        .child(Button::new(SharedString::from(format!("conversation-decline-{id}")), "Decline", ButtonKind::Secondary).compact().on_click(move |_, _, cx| {
                            let _ = decline_view.update(cx, |this, cx| this.call("conversation.answer", json!({ "request": decline, "allow": false }), cx));
                        }))
                        .child(Button::new(SharedString::from(format!("conversation-allow-{id}")), "Allow", ButtonKind::Primary).compact().on_click(move |_, _, cx| {
                            let _ = allow_view.update(cx, |this, cx| this.call("conversation.answer", json!({ "request": allow, "allow": true }), cx));
                        })),
                )
            })
            .children(transcripts)
            .when(report, |d| d.child(self.tool_body(id, kind, tool, window, cx)))
            .into_any_element()
    }

    /// What an opened tool card shows, by kind: never the input's raw JSON for a tool the view knows.
    fn tool_body(&self, id: &str, kind: ToolKind, tool: &Value, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let input = &tool["input"];
        let output = tool["output"].as_str().unwrap_or_default();
        if kind == ToolKind::Skill && skill_loaded(output) {
            return skill_markdown(id, output, self.machine());
        }
        let mut frame = tool_frame();
        match kind {
            ToolKind::Shell => {
                let command = input["command"].as_str().unwrap_or_default();
                frame = frame.child(copy_section(format!("{id}-cmd"), format!("$ {}", shorten_cd(command)), command.to_owned(), window, cx));
                if !output.is_empty() {
                    frame = frame.child(self.output_section(id, output, window, cx).border_t_1().border_color(c("border")));
                }
            }
            ToolKind::Edit => {
                frame = frame.child(self.diff_section(id, &edit_files(input), cx));
            }
            ToolKind::Write => {
                let created = vec![(path_of(input).to_owned(), inline_diff::all(RowKind::Addition, input["content"].as_str().unwrap_or_default()))];
                frame = frame.child(div().px(z(8.0)).pt(z(space::ROW)).text_color(c("dim")).child("Created")).child(self.diff_section(id, &created, cx));
            }
            ToolKind::Todo => {
                frame = frame.child(todo_section(tool));
                if !output.is_empty() && tool["status"] == "failed" {
                    frame = frame.child(self.output_section(id, output, window, cx).border_t_1().border_color(c("border")));
                }
            }
            ToolKind::Read | ToolKind::Grep | ToolKind::Glob | ToolKind::Web | ToolKind::Agent | ToolKind::Skill => {
                if !output.is_empty() {
                    frame = frame.child(self.output_section(id, output, window, cx));
                }
            }
            ToolKind::Other => {
                let rows = input_rows(input);
                if !rows.is_empty() {
                    let key = format!("{id}\u{0}input");
                    frame = frame.child(capped(&key, &self.scroll(&key), div().flex().flex_col().gap(z(space::TIGHT)).p(z(space::ROW)).children(rows)));
                }
                if !output.is_empty() {
                    frame = frame.child(self.output_section(id, output, window, cx).border_t_1().border_color(c("border")));
                }
            }
        }
        div().pt(z(space::TIGHT)).pb(z(space::STACK)).child(frame).into_any_element()
    }

    /// The changed lines of each file, at most `PREVIEW_LINES` in all, as the diff view draws them. A path heads each file
    /// when there are several. "Show all" opens the rest in the card, which scrolls past `CARD_CAP`, and a session with a
    /// checkout offers its diff view too.
    fn diff_section(&self, id: &str, files: &[(String, Vec<Line>)], cx: &mut Context<Self>) -> Div {
        let several = files.len() > 1;
        let all_key = format!("{id}\u{0}diff");
        let all = self.open.contains(&all_key);
        let total: usize = files.iter().map(|(_, lines)| lines.iter().filter(|l| matches!(l, Line::Row(_))).count()).sum();
        let mut room = if all { usize::MAX } else { PREVIEW_LINES };
        let mut hidden = 0;
        let mut section = div().flex().flex_col().py(z(space::TIGHT));
        for (path, lines) in files {
            let (shown, left) = inline_diff::clip(lines, room);
            room -= shown.iter().filter(|l| matches!(l, Line::Row(_))).count();
            hidden += left;
            if shown.is_empty() {
                continue;
            }
            if several {
                let (added, removed) = inline_diff::counts(lines);
                section = section.child(
                    div()
                        .flex()
                        .gap(z(space::ROW))
                        .px(z(8.0))
                        .pt(z(space::TIGHT))
                        .text_size(z(tokens::text::DETAIL))
                        .child(div().min_w_0().truncate().text_color(c("muted")).child(path.clone()))
                        .child(div().flex_none().text_color(c("dim")).child(format!("+{added} -{removed}"))),
                );
            }
            section = section.child(inline_diff::element(path, &shown));
        }
        let section = if all { div().child(capped(&all_key, &self.scroll(&all_key), section)) } else { section };
        let has_checkout = daemon::with_sessions(|d| d.items.get(&self.session).is_some_and(|s| s["kind"] == "code"));
        if hidden == 0 && !all && !has_checkout {
            return section;
        }
        let (item_id, toggle_key) = (id.to_owned(), all_key.clone());
        let footer = div()
            .flex()
            .items_center()
            .gap(z(space::ROW))
            .px(z(8.0))
            .pt(z(space::TIGHT))
            .text_size(z(tokens::text::DETAIL))
            .when(hidden > 0 || all, |d| {
                d.child(
                    div()
                        .id(SharedString::from(format!("conversation-diff-all-{id}")))
                        .debug_selector({
                            let selector = format!("conversation-diff-all-{id}");
                            move || selector
                        })
                        .text_color(c("dim"))
                        .cursor_pointer()
                        .hover(|s| s.text_color(c("foreground")))
                        .on_click(cx.listener(move |this, _, _, cx| this.toggle(&item_id, &toggle_key, cx)))
                        .child(if all { "Show less".to_owned() } else { format!("Show all {total} lines") }),
                )
            })
            .when(has_checkout, |d| {
                d.child(
                    div()
                        .id(SharedString::from(format!("conversation-open-diff-{id}")))
                        .text_color(c("muted"))
                        .cursor_pointer()
                        .hover(|s| s.text_color(c("foreground")))
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(ConversationViewEvent::OpenDiff)))
                        .child("Open in diff view"),
                )
            });
        section.child(footer)
    }

    /// A tool's output: the first lines, with a click for the rest, and its own copy button.
    fn output_section(&self, id: &str, output: &str, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let key = format!("{id}\u{0}all");
        let all = self.open.contains(&key);
        let (shown, total) = clip_lines(output, if all { usize::MAX } else { CLIPPED_LINES });
        let item_id = id.to_owned();
        let toggle_key = key.clone();
        let section = if all {
            let text = div().p(z(space::ROW)).pr(z(36.0)).child(shown);
            div().relative().child(capped(&format!("{id}-out"), &self.scroll(&key), text)).child(copy_corner(format!("{id}-out"), output.to_owned(), window, cx))
        } else {
            copy_section(format!("{id}-out"), shown, output.to_owned(), window, cx)
        };
        section.when(total > CLIPPED_LINES, |d| {
            d.child(
                div()
                    .id(SharedString::from(format!("conversation-all-{id}")))
                    .px(z(8.0))
                    .pb(z(space::ROW))
                    .text_color(c("dim"))
                    .cursor_pointer()
                    .hover(|s| s.text_color(c("foreground")))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle(&item_id, &toggle_key, cx)))
                    .child(if all { "Show less".to_owned() } else { format!("Show all {total} lines") }),
            )
        })
    }

    fn header(&self, view: &Value, cx: &mut Context<Self>) -> impl IntoElement {
        let name = daemon::with_sessions(|d| d.items.get(&self.session).and_then(|s| s["name"].as_str().map(str::to_owned))).unwrap_or_else(|| self.session.clone());
        let status = view["status"].as_str().unwrap_or("stopped");
        let can_interrupt = interruptible(view) || self.shell_running();
        let mark = AgentStatus::parse(if status == "starting" { "working" } else { status });
        let status_words = match (status, mark) {
            ("starting", _) => "Starting",
            (_, Some(mark)) => mark.label(),
            _ => "Not running",
        };
        let interrupt_tip = if can_interrupt { "Interrupt (Esc)" } else { "Interrupt: the agent isn't working" };
        let shared = self.live_share();
        let narrow = shared.is_some() && self.bar_is_narrow();
        let words = div()
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap(z(space::STACK))
            .overflow_hidden()
            .child(ui::icon(Icon::Chat, sidebar_icons::ROW_ICON, c("dim")))
            .child(div().min_w_0().truncate().text_size(z(tokens::text::BODY)).font_weight(FontWeight::MEDIUM).child(name))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(z(space::STACK))
                    .text_size(z(tokens::text::DETAIL))
                    .text_color(c("dim"))
                    .flex_none()
                    .when_some(mark, |d, m| d.child(ui::status_mark(m, sidebar_icons::ROW_ICON)))
                    .when(!narrow || mark.is_none(), |d| d.child(status_words))
                    .when_some(view["turn_started_at"].as_u64().filter(|_| !narrow), |d, start| d.child(turn_clock("conversation-header-clock", start))),
            );
        ui::shell::bar().child(words).child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(z(space::HAIR))
                .children(shared.as_ref().map(|share| self.chat_button(share, cx)))
                .children(shared.as_ref().map(|share| self.share_chip(share, narrow, cx)))
                .child(
                    sidebar_icons::header_button("conversation-interrupt", Icon::Stop)
                        .debug_selector(|| "conversation-interrupt".into())
                        .tooltip(ui::tip(interrupt_tip))
                        .when(!can_interrupt, |d| d.opacity(tokens::fade::DISABLED).cursor_default())
                        .when(can_interrupt, |d| d.on_click(cx.listener(|this, _, _, cx| this.interrupt(cx)))),
                )
                // Always enabled: the way back must work even when the agent's status is stuck; the window asks before it cuts a turn off.
                .child(
                    sidebar_icons::header_button("conversation-to-terminal", Icon::Terminal)
                        .debug_selector(|| "conversation-to-terminal".into())
                        .tooltip(ui::tip("Terminal View"))
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(ConversationViewEvent::ToTerminal(None)))),
                ),
        )
    }

    /// The pane is drawn cached, so the send button and the shell look change only when emptiness or the `!` flips,
    /// not per key.
    fn composer_changed(&mut self, cx: &mut Context<Self>) {
        let (empty, shell) = {
            let text = self.composer.read(cx).value();
            (text.trim().is_empty(), shell_command(&text).is_some())
        };
        if std::mem::replace(&mut self.composer_empty, empty) != empty | (std::mem::replace(&mut self.shell_mode, shell) != shell) {
            cx.notify();
        }
        self.refresh_completion(cx);
        self.keep_draft(cx);
    }

    fn interrupt(&mut self, cx: &mut Context<Self>) {
        if self.guest.is_some() {
            return;
        }
        self.call("conversation.interrupt", json!({}), cx);
    }

    /// Whether a person's `!` command runs now.
    fn shell_running(&self) -> bool {
        daemon::with_conversation(&self.session, &self.agent, |c| c.is_some_and(|c| shell_runs(&c.items)))
    }

    /// Nothing was said yet and nothing waits: the feed's room names the agent and the composer's marks.
    fn is_new_chat(&self, view: &Value, cx: &App) -> bool {
        if self.guest.is_some() {
            return false;
        }
        let empty = daemon::with_conversation(&self.session, &self.agent, |c| c.is_some_and(|c| c.items.is_empty()));
        empty && !live(view) && self.asks.read(cx).is_empty() && !self.has_proposal_rows()
    }

    /// The left of the line under the composer while it holds a `!` command: where it runs and when the agent sees it.
    pub(super) fn shell_hint(&self) -> Stateful<Div> {
        let session = daemon::with_sessions(|d| d.items.get(&self.session).cloned()).unwrap_or_default();
        div()
            .id("conversation-shell-hint")
            .debug_selector(|| "conversation-shell-hint".into())
            .flex_1()
            .min_w_0()
            .px(z(2.0))
            .truncate()
            .text_size(z(tokens::text::DETAIL))
            .text_color(c("dim"))
            .child(shell_hint_words(&session))
    }

    /// Finds the word at the composer's cursor that asks for completions and fills the rows: commands at once from
    /// the view, files from the session's machine. Draws again only when what shows can change.
    fn refresh_completion(&mut self, cx: &mut Context<Self>) {
        let (text, cursor) = {
            let composer = self.composer.read(cx);
            (composer.value().to_string(), composer.cursor())
        };
        if self.completion_closed.as_deref().is_some_and(|closed| closed != text) {
            self.completion_closed = None;
        }
        let found = if self.completion_closed.is_some() { None } else { completions::trigger(&text, cursor) };
        let Some(trigger) = found else {
            if self.completion.take().is_some() {
                cx.notify();
            }
            return;
        };
        if self.completion.as_ref().is_some_and(|c| c.trigger == trigger) {
            return;
        }
        let kept = self.completion.take().filter(|c| c.trigger.kind == trigger.kind).map(|c| c.rows).unwrap_or_default();
        match trigger.kind {
            completions::Kind::Commands(mark) => {
                let rows = daemon::with_conversation(&self.session, &self.agent, |c| c.map(|c| completions::command_rows(&c.view["commands"], mark, &trigger.query))).unwrap_or_default();
                self.completion = Some(Completion { trigger, rows, at: 0 });
            }
            completions::Kind::Files => {
                self.files_asked += 1;
                let (asked, query) = (self.files_asked, trigger.query.clone());
                self.completion = Some(Completion { trigger, rows: kept, at: 0 });
                let params = json!({ "session": self.session, "query": query, "limit": completions::MAX_ROWS });
                cx.spawn(async move |this, cx| {
                    let reply = cx.background_executor().spawn(async move { daemon::call("conversation.files", params) }).await;
                    let _ = this.update(cx, |this, cx| {
                        if this.files_asked != asked {
                            return;
                        }
                        if let (Ok(answer), Some(completion)) = (reply, this.completion.as_mut()) {
                            completion.rows = completions::file_rows(&answer);
                            completion.at = 0;
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
        }
        cx.notify();
    }

    /// Up from the composer's first line recalls the previous sent message, Down from its last line the next one and,
    /// past the newest, the draft. An open menu, completion list or question card keeps the arrows. Whether it took
    /// the key.
    fn history_key(&mut self, keystroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(dir) = history::Dir::of(&keystroke.key).filter(|_| !keystroke.modifiers.modified()) else { return false };
        if self.chip_menu.is_some() || self.completion.as_ref().is_some_and(|c| !c.rows.is_empty()) {
            return false;
        }
        let (text, allowed) = {
            let composer = self.composer.read(cx);
            let text = composer.value().to_string();
            let allowed = history::caret_allows(&text, composer.cursor(), composer.selected_range().is_empty(), dir);
            (text, allowed)
        };
        if !allowed {
            return false;
        }
        let sent = daemon::with_conversation(&self.session, &self.agent, |c| c.map(|c| history::sent_messages(&c.items))).unwrap_or_default();
        let next = match self.history.step(&sent, &text, dir) {
            history::Step::Show(next) => next,
            history::Step::Stay => return true,
            history::Step::Pass => return false,
        };
        // A recalled `/command` would open the command list, which then takes the next Up; it stays shut until the
        // person edits the text.
        self.completion = None;
        self.completion_closed = Some(next.clone());
        let end = next.len();
        self.composer.update(cx, |s, cx| {
            s.set_value(next, window, cx);
            s.set_selected_range(end..end, cx);
        });
        self.composer_changed(cx);
        cx.notify();
        true
    }

    /// Up and Down move (wrapping), Tab accepts, Esc closes until the text changes. Enter on a command accepts it and
    /// sends, as the agent's own TUI does, so `/cle` + Enter runs `/clear`; Enter on a file only accepts, since the
    /// message goes on after it (t-45hou29k). Letters stay with the composer, which narrows the list. A modified key
    /// (Shift+Enter's newline) is left to the composer.
    fn completion_key(&mut self, keystroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let m = keystroke.modifiers;
        if m.platform || m.control || m.alt || m.shift {
            return false;
        }
        let Some(completion) = self.completion.as_mut() else { return false };
        let key = match keystroke.key.as_str() {
            "up" => ui::list_nav::NavKey::Up,
            "down" => ui::list_nav::NavKey::Down,
            "tab" | "enter" => {
                let at = completion.at.min(completion.rows.len().saturating_sub(1));
                let sends = keystroke.key == "enter" && matches!(completion.trigger.kind, completions::Kind::Commands(_));
                self.accept_completion(at, window, cx);
                if sends {
                    self.send(window, cx);
                }
                return true;
            }
            "escape" => {
                self.completion = None;
                self.completion_closed = Some(self.composer.read(cx).value().to_string());
                cx.notify();
                return true;
            }
            _ => return false,
        };
        if let ui::list_nav::Nav::Move(to) = ui::list_nav::step(Some(completion.at), key, &ui::list_nav::flat(completion.rows.len()), ui::list_nav::PAGE, ui::list_nav::Edge::Wrap) {
            completion.at = to;
            cx.notify();
        }
        true
    }

    fn accept_completion(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(completion) = self.completion.take() else { return };
        let Some(row) = completion.rows.get(at) else { return };
        if row.tag == "Terminal" {
            self.composer.update(cx, |s, cx| s.set_value("", window, cx));
            self.keep_draft(cx);
            cx.emit(ConversationViewEvent::ToTerminal(Some(row.insert.clone())));
            return;
        }
        let text = self.composer.read(cx).value().to_string();
        let (next, caret) = completions::accept(&text, &completion.trigger.range, row);
        self.composer.update(cx, |s, cx| {
            s.set_value(next, window, cx);
            s.set_selected_range(caret..caret, cx);
        });
        let focus = self.composer.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        self.refresh_completion(cx);
        self.keep_draft(cx);
        cx.notify();
    }

    /// The completions over the composer, at its width: each row's label, its detail dimmed, and its tag.
    fn completion_popup(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let completion = self.completion.as_ref().filter(|c| !c.rows.is_empty())?;
        let anchor = self.anchors.bounds(COMPOSER_ANCHOR)?;
        let at = completion.at.min(completion.rows.len() - 1);
        let rows: Vec<AnyElement> = completion
            .rows
            .iter()
            .enumerate()
            .map(|(n, row)| {
                ui::select::row(SharedString::from(format!("conversation-complete-{n}")), n == at, true)
                    .cursor_pointer()
                    .text_size(z(tokens::text::BODY))
                    .child(div().flex_none().max_w(relative(0.6)).truncate().text_color(c("foreground")).child(row.label.clone()))
                    .child(div().flex_1().min_w_0().truncate().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(row.detail.clone()))
                    .when(!row.tag.is_empty(), |d| d.child(div().flex_none().text_size(z(tokens::text::CAPTION)).text_color(c("muted")).child(row.tag)))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.accept_completion(n, window, cx);
                        }),
                    )
                    .into_any_element()
            })
            .collect();
        let list = ui::select::popover_chrome("conversation-completions").w(anchor.size.width).max_h(z(COMPLETION_HEIGHT)).overflow_y_scroll().p(z(4.0)).children(rows);
        Some(deferred(ui::popover::place(ui::MenuAt::Below(anchor)).child(list)).with_priority(40).into_any_element())
    }

    /// The input: one line that grows as the person writes, with the send button inside its right edge and the
    /// attached files' chips above the text.
    /// One raised box (Hayden's composer reference, t-8v2ss51p): attachment chips, the text, then a row inside the box
    /// with attach, the model chip and the send button. The permission mode and the context meter are the session's,
    /// so they sit in the line under the box.
    fn composer_box(&self, view: &Value, can_write: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let agent = view["agent"].as_str().unwrap_or_default();
        div()
            .relative()
            .flex()
            .flex_col()
            .gap(z(space::STACK))
            .px(z(10.0))
            .pt(z(10.0))
            .pb(z(8.0))
            .child(self.anchors.track(COMPOSER_ANCHOR))
            .rounded(z(tokens::radius::XL))
            .border_1()
            .border_color(c(if self.shell_mode { "accent" } else { "border" }))
            .bg(c("raised"))
            .when(!can_write, |d| d.opacity(tokens::fade::DISABLED))
            .children(self.quote_cards(cx))
            .children(self.file_chips(cx))
            .child(div().min_w_0().px(z(4.0)).text_size(z(tokens::text::FIELD)).child(Textarea::new(&self.composer)))
            .child(control_row(self.attach_button(can_write, cx), (!agent.is_empty()).then(|| self.model_chip(view, can_write, cx)), self.send_button(view, can_write, cx).into_any_element()))
    }

    /// One square in one place for send and stop. It takes the ink's fill, which stands out on either theme, only
    /// when Enter would send; at rest and as the stop button it is a neutral step, so the box stays quiet.
    fn send_button(&self, view: &Value, can_write: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let look = send_look(can_write, !self.composer_empty || !self.files.is_empty() || !self.quotes.is_empty(), interruptible(view) || self.shell_running());
        let ink = c("foreground");
        let (fill, mark, glyph, tip) = match look {
            SendLook::Rest => (c("selected"), c("dim"), Icon::ArrowUp, "Send: write a message first"),
            SendLook::Ready => (ink, ui::button::ink_on(ink), Icon::ArrowUp, "Send (Enter) \u{b7} Shift+Enter for a new line"),
            SendLook::Stop => (c("selected"), ink, Icon::Stop, "Interrupt (Esc)"),
        };
        let tip = if look == SendLook::Ready { queue::send_tip(view) } else { None }.unwrap_or_else(|| tip.to_owned());
        div()
            .id("conversation-send")
            .debug_selector(move || format!("conversation-send-{look:?}").to_lowercase())
            .flex_none()
            .size(z(SEND))
            .flex()
            .items_center()
            .justify_center()
            .rounded(z(tokens::radius::CONTROL))
            .bg(fill)
            .child(ui::icon(glyph, sidebar_icons::HEADER_ICON, mark))
            .tooltip(ui::tip(tip))
            .map(|d| match look {
                SendLook::Rest => d.cursor_default(),
                SendLook::Ready => d.cursor_pointer().on_click(cx.listener(|this, _, _, cx| {
                    this.pending_send = true;
                    cx.notify();
                })),
                SendLook::Stop => d.cursor_pointer().on_click(cx.listener(|this, _, _, cx| this.interrupt(cx))),
            })
    }

    fn set_mode(&mut self, mode: &str, cx: &mut Context<Self>) {
        self.call("conversation.mode", json!({ "mode": mode }), cx);
    }

    fn set_model(&mut self, params: Value, cx: &mut Context<Self>) {
        self.call("conversation.model", params, cx);
    }

    fn keep_subagent_rows(&mut self) {
        let rows = &mut self.subagent_rows;
        daemon::with_conversation(&self.session, &self.agent, |c| {
            if let Some(c) = c {
                rows.keep(&session_info::shown(session_info::lineage(&c.items, session_info::stopped(&c.view))), c.view["model"].as_str());
            }
        });
    }

    /// Stops one subagent of `call`, or without `subagent` all that are at work. The rows change when the agent reports it.
    fn stop_subagents(&mut self, call: &str, subagent: Option<&str>, cx: &mut Context<Self>) {
        let mut params = json!({ "call": call });
        if let Some(subagent) = subagent {
            params["subagent"] = json!(subagent);
        }
        self.call("conversation.subagent_stop", params, cx);
    }

    /// The Stop on the card of a call with several subagents, for all of them.
    fn stop_all_button(&self, id: &str, tool: &Value, cx: &mut Context<Self>) -> Option<AnyElement> {
        let several = self.guest.is_none() && subagents_of(tool).len() > 1;
        let stop = session_info::Stop::of_call(tool).filter(|_| several)?;
        let (tip, disabled) = match stop {
            session_info::Stop::Can => (session_info::stop_all_tip(tool), false),
            session_info::Stop::Cannot(why) => (why, true),
        };
        let call = id.to_owned();
        let button = Button::new(SharedString::from(format!("conversation-stop-all-{id}")), "Stop all", ButtonKind::Secondary).in_row().tip(tip).disabled(disabled);
        // The slot takes the click of a faded button too, so that it never folds the card.
        let slot = div().id(SharedString::from(format!("conversation-stop-all-slot-{id}"))).flex_none().child(button);
        Some(
            slot.on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                if !disabled {
                    this.stop_subagents(&call, None, cx);
                }
            }))
            .into_any_element(),
        )
    }

    /// What a pick in `menu` does. A model menu's ids name what they set (`model:opus`, `effort:high`).
    fn pick_from_menu(&mut self, menu: ChipMenu, id: &str, cx: &mut Context<Self>) {
        match (menu, id.split_once(':')) {
            (ChipMenu::Subagents, _) => match session_info::stop_target(id) {
                Some((call, subagent)) => {
                    self.keep_subagent_rows();
                    self.stop_subagents(call, Some(subagent), cx);
                }
                None => {
                    let opened = self.open_transcript(id);
                    self.reveal(session_info::call_of(id), cx);
                    if opened {
                        self.hold_at(session_info::call_of(id));
                    }
                }
            },
            (ChipMenu::Shells | ChipMenu::Widgets | ChipMenu::Questions, _) => {}
            (ChipMenu::Mode, _) => self.set_mode(id, cx),
            (ChipMenu::Model, Some(("model", value))) => self.set_model(json!({ "model": value }), cx),
            (ChipMenu::Model, Some(("effort", level))) => self.set_model(json!({ "effort": level }), cx),
            (ChipMenu::Model, _) => {}
        }
    }

    /// A key press while a chip's menu is open. Answers whether the menu took it.
    fn menu_key(&mut self, keystroke: &Keystroke, cx: &mut Context<Self>) -> bool {
        let Some(menu) = self.chip_menu else { return false };
        let Some(entries) = daemon::with_conversation(&self.session, &self.agent, |c| c.map(|c| menu_entries(menu, &c.view, &c.items, &self.subagent_rows))) else { return false };
        match self.menu_list.handle_key(keystroke, &entries) {
            ui::MenuKey::Pick(id) => {
                self.chip_menu = None;
                self.pick_from_menu(menu, &id, cx);
            }
            ui::MenuKey::Dismiss => self.chip_menu = None,
            ui::MenuKey::Handled => {}
            ui::MenuKey::Ignored => return false,
        }
        cx.notify();
        true
    }

    fn toggle_menu(&mut self, menu: ChipMenu, cx: &mut Context<Self>) {
        self.chip_menu = if self.chip_menu == Some(menu) { None } else { Some(menu) };
        self.menu_list = ui::MenuList::default();
        self.subagent_rows = Default::default();
        if self.chip_menu == Some(ChipMenu::Shells) {
            self.watch_shells(cx);
        }
        cx.notify();
    }

    /// A composer chip: its label and a chevron, which open `menu`. A chip that is not `interactive` is a faded label.
    fn chip(&self, menu: ChipMenu, label: impl IntoElement, tip: String, look: ChipLook, interactive: bool, cx: &mut Context<Self>) -> AnyElement {
        let name = menu.anchor();
        let ink = match look {
            ChipLook::Quiet | ChipLook::Mode { risky: false } => c("dim"),
            ChipLook::Model | ChipLook::Mode { risky: true } => c("muted"),
            ChipLook::Status(status) => c(status.token()),
            ChipLook::Needs => c(AgentStatus::Blocked.token()),
        };
        let tinted = matches!(look, ChipLook::Status(_) | ChipLook::Needs);
        let open = if menu == ChipMenu::Questions { self.later(cx).read(cx).is_open() } else { self.chip_menu == Some(menu) };
        let chip = div()
            .id(name)
            .relative()
            .flex()
            .map(|d| if look == ChipLook::Model { d.min_w_0() } else { d.flex_none() })
            .items_center()
            .gap(z(space::HAIR))
            .h(z(20.0))
            .px(z(6.0))
            .rounded(z(tokens::radius::CONTROL_SM))
            .text_size(z(tokens::text::CAPTION))
            .text_color(ink)
            .when(tinted, |d| d.bg(tokens::tint(ink, tokens::Tint::Wash)))
            .when(open, |d| d.bg(c("hover")))
            .tooltip(ui::tip(tip))
            .when_some(if let ChipLook::Mode { risky } = look { Some(risky) } else { None }, |d, risky| {
                d.child(if risky { ui::icon(Icon::ShieldOff, 12.0, c("warning")) } else { ui::icon(Icon::Shield, 12.0, ink) })
            })
            .when_some(if let ChipLook::Status(status) = look { Some(status) } else { None }, |d, status| d.child(ui::status_mark::run_mark(status, 12.0)))
            .when(look == ChipLook::Needs, |d| d.child(ui::status_mark(AgentStatus::Blocked, 12.0)))
            .child(label)
            .child(ui::icon(Icon::ChevronDown, 12.0, ink))
            .child(self.anchors.track(name));
        if interactive {
            chip.cursor_pointer()
                .hover(|s| s.bg(c("hover")))
                .on_click(cx.listener(move |this, _, window, cx| match menu {
                    ChipMenu::Questions => this.toggle_questions(true, window, cx),
                    _ => this.toggle_menu(menu, cx),
                }))
                .into_any_element()
        } else {
            chip.opacity(tokens::fade::DISABLED).cursor_default().into_any_element()
        }
    }

    /// The paperclip: a file picker for files and images. It takes focus, so Tab reaches it and Enter or Space opens it.
    fn attach_button(&self, can_write: bool, cx: &mut Context<Self>) -> AnyElement {
        let button = ui::icon_button("conversation-attach", Icon::Paperclip, false).size(z(20.0)).tooltip(ui::tip("Attach files or images"));
        if !can_write {
            return button.opacity(tokens::fade::DISABLED).cursor_default().into_any_element();
        }
        button.track_focus(&self.attach_focus).tab_stop(true).focus_visible(|s| s.bg(c("hover"))).on_click(cx.listener(|this, _, _, cx| this.pick_files(cx))).into_any_element()
    }

    /// The picked files above the text as a wrapping row of badges, each with its picture or a file icon, its name cut in
    /// the middle and an x that shows on hover.
    fn file_chips(&self, cx: &mut Context<Self>) -> Option<Div> {
        if self.files.is_empty() {
            return None;
        }
        let chips: Vec<AnyElement> = self.files.iter().enumerate().map(|(ix, chip)| self.file_chip(ix, chip, cx)).collect();
        Some(div().flex().flex_wrap().gap(z(space::TIGHT)).children(chips))
    }

    fn file_chip(&self, ix: usize, chip: &attach::Chip, cx: &mut Context<Self>) -> AnyElement {
        let picture = match self.file_thumbs.get(&chip.path) {
            Some(loaded @ crate::conversation_image::Loaded::Ready(_)) => Some(crate::conversation_image::element(loaded, ObjectFit::Cover)),
            _ => None,
        };
        file_badge(ix, chip, picture, cx.listener(move |this, _, _, cx| this.remove_file(ix, cx))).into_any_element()
    }

    /// The mode chip under the composer: the agent's permission mode, which opens the menu of its modes. An agent
    /// with no modes (pi) has no chip, since there is nothing it could ever pick. A risky mode keeps the agent's own
    /// word for it and shows in the icon alone, a struck shield in `warning` (Hayden, t-du0xurze: the yellow label
    /// was the loudest thing in the pane).
    pub(super) fn mode_chip(&self, view: &Value, can_write: bool, cx: &mut Context<Self>) -> Option<AnyElement> {
        if view["modes"].as_array().is_none_or(Vec::is_empty) {
            return None;
        }
        let info = view["mode"].as_str().map(|m| mode_info(view, m));
        let risky = info.as_ref().is_some_and(|i| i.risky);
        let tip = match (can_write, &info) {
            (false, _) => "Permission mode: switch to the conversation view to change it".to_owned(),
            (true, Some(info)) => format!("Permission mode: {} (Shift+Tab cycles)", info.hint),
            (true, None) => "Permission mode: the agent's own setting (Shift+Tab cycles)".to_owned(),
        };
        let label = info.map_or(SharedString::from("Default mode"), |i| i.label);
        Some(self.chip(ChipMenu::Mode, label, tip, ChipLook::Mode { risky }, can_write, cx))
    }

    /// The composer's model chip: the agent's model and effort, which opens the menu of its models and the effort
    /// levels of the current one. It is always there, so nothing moves when the list comes; until then it only shows,
    /// and its tooltip says why.
    fn model_chip(&self, view: &Value, can_write: bool, cx: &mut Context<Self>) -> AnyElement {
        let listed = !model_choices(view).is_empty();
        let program = crate::programs::of(view["agent"].as_str().filter(|a| !a.is_empty()), &[]);
        // The mark of the model's family, in its own brand colour, where the programs table has one (Hayden,
        // t-sw2c3w6b: the orange Claude spark, not Anthropic's wordmark in the chip's ink); else the agent's own.
        let own = |key: &str| program[key].as_str().filter(|i| !i.is_empty());
        let mark = match own("model_icon") {
            Some(path) => Some(ui::program_mark(path, false, 12.0, c("muted"))),
            None => own("icon").map(|path| ui::program_mark(path, program["tint"].as_bool().unwrap_or(true), 12.0, c("muted"))),
        };
        let label = div().flex().min_w_0().items_center().gap(z(space::TIGHT)).children(mark).child(div().min_w_0().truncate().child(model_label(view)));
        self.chip(ChipMenu::Model, label, model_tip(view, can_write), ChipLook::Model, can_write && listed, cx)
    }

    fn chip_menu(&self, view: &Value, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.chip_menu?;
        if menu == ChipMenu::Shells {
            return Some(self.shells_popover(cx));
        }
        if menu == ChipMenu::Widgets {
            return self.widgets_popover(view, cx);
        }
        let entries = daemon::with_conversation(&self.session, &self.agent, |c| menu_entries(menu, view, c.map_or(&[], |c| &c.items), &self.subagent_rows));
        let this = cx.entity().downgrade();
        Some(
            ui::menu(
                menu.menu_id(),
                self.anchors.below(menu.anchor(), Point::default()),
                &self.menu_list,
                entries,
                cx.listener(move |this, id: &SharedString, _, cx| this.pick_from_menu(menu, id, cx)),
                move |_, cx| {
                    let _ = this.update(cx, |this, cx| {
                        this.chip_menu = None;
                        cx.notify();
                    });
                },
            )
            .into_any_element(),
        )
    }

    /// The list's last row. While a turn runs it is the turn's activity line, so the line sits under the latest
    /// message and scrolls with the transcript; between turns it is the space under the last message. Nothing between
    /// the transcript and the composer keeps room for it (Hayden, t-ab80b7bk: a band there hid what scrolled under it).
    fn tail_row(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let view = daemon::with_conversation(&self.session, &self.agent, |c| c.map(|c| c.view.clone())).unwrap_or_default();
        let proposals = self.proposal_tail(window, cx);
        let asks = (!self.asks.read(cx).is_empty()).then(|| div().px(self.lane_padding()).pt(z(space::BLOCK)).child(self.asks.clone()));
        if !live(&view) {
            return div().id("conversation-tail").when_some(asks, |d, asks| d.child(asks)).children(proposals).pb(z(space::TURN)).into_any_element();
        }
        let words = view["activity"].as_str().unwrap_or_default().to_owned();
        let mark = if view["status"] == "blocked" { AgentStatus::Blocked } else { AgentStatus::Working };
        let words = if mark == AgentStatus::Working { running_light(words, tokens::text::DETAIL, None, c("muted"), window, cx) } else { div().min_w_0().truncate().child(words).into_any_element() };
        let line = div()
            .id("conversation-live")
            .debug_selector(|| "conversation-live".into())
            .h(z(DIM_ROW))
            .flex()
            .items_center()
            .gap(z(space::ROW))
            .text_size(z(tokens::text::DETAIL))
            .text_color(c("muted"))
            .child(ui::status_mark(mark, sidebar_icons::ROW_ICON))
            .child(words)
            .when_some(view["turn_started_at"].as_u64(), |d, start| d.child(turn_clock("conversation-live-clock", start)))
            .child(div().flex_1())
            .when(interruptible(&view) && self.guest.is_none(), |d| {
                d.child(
                    div()
                        .id("conversation-live-stop")
                        .flex_none()
                        .px(z(6.0))
                        .rounded(z(tokens::radius::CONTROL_SM))
                        .text_color(c("dim"))
                        .cursor_pointer()
                        .hover(|s| s.bg(c("hover")).text_color(c("foreground")))
                        .tooltip(ui::tip("Interrupt the turn (Esc)"))
                        .child("Stop")
                        .on_click(cx.listener(|this, _, _, cx| this.interrupt(cx))),
                )
            });
        div()
            .id("conversation-tail")
            .when_some(asks, |d, asks| d.child(asks))
            .children(proposals)
            .child(div().px(self.lane_padding() + z(8.0)).pt(z(space::BLOCK)).pb(z(space::BLOCK)).child(line))
            .into_any_element()
    }

    /// The round button that scrolls back to the latest message, over the transcript's bottom edge while the person
    /// reads further up, with a dot for messages that arrived meanwhile.
    fn jump_button(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let shown = self.jump_wanted();
        self.jump_shown.set(shown);
        if !shown {
            return None;
        }
        let size = z(ui::shell::BUTTON);
        Some(
            div().absolute().bottom(z(12.0)).left_0().right_0().flex().justify_center().child(
                div()
                    .id("conversation-jump")
                    .relative()
                    .size(size)
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(c("popover"))
                    .border_1()
                    .border_color(c("border"))
                    .shadow(vec![BoxShadow { color: c("shadow"), offset: point(px(0.0), px(2.0)), blur_radius: px(8.0), spread_radius: px(0.0), inset: false }])
                    .cursor_pointer()
                    .hover(|s| s.bg(c("hover")))
                    .tooltip(ui::tip("Jump to the latest"))
                    .child(ui::icon(Icon::ArrowDown, sidebar_icons::HEADER_ICON, c("foreground")))
                    .when(self.unseen > 0, |d| d.child(div().absolute().top(z(-2.0)).right(z(-2.0)).size(z(8.0)).rounded_full().bg(c("accent"))))
                    .on_click(cx.listener(|this, _, _, cx| this.jump_to_latest(cx))),
            ),
        )
    }
}

/// A turn's elapsed time, counted from the daemon's start instant. The animation redraws it once a second; the view
/// keeps no timer.
/// The width the person's Markdown needs, from its source lines: `measure(line, mono)` shapes a line in
/// the body font or in code's, and `text_size` is the body's size in pixels. It errs wide, since the
/// source's marks (`**`, backticks, link targets) take room the rendered text does not: a line that
/// wraps one word early reads worse than a bubble a little wider than its text.
fn words_width(words: &str, text_size: f32, measure: impl Fn(&str, bool) -> f32) -> f32 {
    // A code block's 14 px sides and 1 px rim; its header holds the language, Wrap and Copy.
    const CODE_SIDES: f32 = 30.0;
    const CODE_HEADER: f32 = 120.0;
    let slack = text_size * 0.5;
    let mut fenced = false;
    let mut widest: f32 = 0.0;
    for line in words.lines() {
        let lead = line.trim_start();
        let width = if lead.starts_with("```") || lead.starts_with("~~~") {
            fenced = !fenced;
            if fenced { measure(lead.trim_start_matches(['`', '~']), false) + CODE_HEADER } else { 0.0 }
        } else if fenced {
            measure(line, true) + CODE_SIDES
        } else {
            let hashes = lead.chars().take_while(|c| *c == '#').count();
            let heading = (1..=6).contains(&hashes) && lead[hashes..].starts_with(' ');
            let listed = lead.starts_with(['-', '*', '+']) && lead[1..].starts_with(' ') || lead.split_once(". ").is_some_and(|(n, _)| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()));
            let scale = if heading { crate::markdown::typography::HEADING_SCALE[hashes - 1] } else { 1.0 };
            measure(line, false) * scale + if listed { text_size } else { 0.0 }
        };
        widest = widest.max(width);
    }
    widest + slack
}

/// The person's words in their bubble: the reply's Markdown and typography, keeping the line breaks
/// they typed, since a chat message is not a document that reflows.
fn user_words(id: String, words: String) -> crate::markdown::Body {
    crate::markdown::Body::new(id, words).hard_breaks(true).long_form(crate::markdown::reader::settings_for(crate::markdown::reader::Surface::Conversation))
}

/// What the person sees when the daemon did not answer in time. The call may still have gone through.
const NO_ANSWER_NOTICE: &str = "Ktrlr did not hear back in time. It may still have worked, so check the chat before you try again.";

/// No answer from the daemon, or to the daemon from the session's machine. The client gives a read that ran out of time no
/// kind of its own, so that one is told by its kind and the start of its words.
fn is_no_answer(e: &RpcError) -> bool {
    let hub_waited = e.data.detail.as_ref().is_some_and(|detail| detail["may_have_applied"] == true);
    hub_waited || (e.data.kind == ErrorKind::Unavailable && e.message.starts_with("the daemon did not answer in time"))
}

/// The daemon keeps a message it could not deliver as a not-sent row and names the row here.
fn kept_as_row(e: &RpcError) -> bool {
    e.data.detail.as_ref().is_some_and(|detail| detail.get("not_sent").is_some())
}

/// The words of a failed send go back to the composer, unless the chat has them: in a not-sent row, or, when the call got no
/// answer, as a message that is on its way (`shown`).
fn words_are_lost(e: &RpcError, shown: bool) -> bool {
    !kept_as_row(e) && !(is_no_answer(e) && shown)
}

/// What a failed call says above the composer, none when the not-sent row says it already.
fn failure_notice(e: &RpcError) -> Option<String> {
    if kept_as_row(e) {
        None
    } else if is_no_answer(e) {
        Some(NO_ANSWER_NOTICE.to_owned())
    } else {
        Some(e.message.clone())
    }
}

/// The agent's own error above the composer, none when a not-sent row already says it.
fn agent_error<'a>(view: &'a Value, items: &[Value]) -> Option<&'a str> {
    view["error"].as_str().filter(|error| !items.iter().any(|item| item["not_sent"]["hint"].as_str() == Some(error)))
}

/// Sends a not-sent row's message again in place of the row. The files were uploaded the first time.
fn send_again_params(row: &str, not_sent: &Value) -> Value {
    let attachments: Vec<String> = not_sent["attachments"].as_array().into_iter().flatten().filter_map(|a| a.as_str().map(str::to_owned)).collect();
    let mut params = attach::send_params(not_sent["text"].as_str().unwrap_or_default(), &attachments);
    params["replaces"] = json!(row);
    params
}

/// A part of the person's message: their words, or a block they pasted.
#[derive(Debug, PartialEq)]
enum Segment {
    /// What the words above it answer: the question of a late answer.
    Caption(String),
    Text(String),
    Pasted(String),
}

/// One attached file in the composer as a small pill (Hayden, t-84ydou9k): its picture, or a file-type icon until there is
/// one, its name cut in the middle, and an x that shows while the pill is hovered and keeps its place either way. The
/// full path is the tooltip.
/// A quote waiting in the composer: the text and the person's comment on it.
struct QuoteCard {
    text: String,
    comment: Entity<InputState>,
    _changed: Subscription,
}

/// A settled selection in a reply, and where it ended in the window.
struct QuotePick {
    /// The reply's item id.
    reply: String,
    text: String,
    at: Point<Pixels>,
    /// The feed's scroll when the selection settled.
    scroll: Point<Pixels>,
    /// The person dragged upward, so the selection lies below `at` and the button goes above it.
    above: bool,
}

/// A quote card in the composer, the attachment pills' family: the quoted text behind a quote's rule, cut to three
/// lines, the comment field under it, and an x that shows on hover and keeps its place.
fn quote_card(ix: usize, text: &str, comment: &Entity<InputState>, on_remove: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static) -> AnyElement {
    const GROUP: &str = "conversation-quote";
    let remove = div()
        .id(SharedString::from(format!("conversation-quote-remove-{ix}")))
        .debug_selector(move || format!("conversation-quote-remove-{ix}"))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(z(FILE_REMOVE))
        .rounded_full()
        .cursor_pointer()
        .hover(|s| s.bg(c("hover")))
        .child(ui::icon(Icon::Close, 9.0, c("chip_foreground")))
        .tooltip(ui::tip("Remove quote"))
        .on_click(on_remove);
    let quoted = div()
        .flex()
        .gap(z(space::TIGHT))
        .child(div().flex_none().w(z(2.0)).rounded_full().bg(c("dim")))
        .child(div().flex_1().min_w_0().text_size(z(tokens::text::DETAIL)).text_color(c("muted")).line_clamp(3).child(text.to_owned()))
        .child(ui::hover_only(remove, GROUP));
    div()
        .id(SharedString::from(format!("conversation-quote-{ix}")))
        .debug_selector(move || format!("conversation-quote-{ix}"))
        .group(GROUP)
        .flex()
        .flex_col()
        .gap(z(space::TIGHT))
        .p(z(6.0))
        .rounded(z(tokens::radius::LG))
        .bg(tokens::tint(c("foreground"), tokens::Tint::Wash))
        .child(quoted)
        .child(div().pl(z(6.0)).text_size(z(tokens::text::DETAIL)).child(Input::new(comment)))
        .into_any_element()
}

fn file_badge(ix: usize, chip: &attach::Chip, picture: Option<AnyElement>, on_remove: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static) -> Stateful<Div> {
    const GROUP: &str = "conversation-file";
    let picture = picture.unwrap_or_else(|| ui::icon(if chip.image { Icon::Image } else { Icon::Document }, 11.0, c("chip_foreground")).into_any_element());
    let name: SharedString = chip.name.clone().into();
    let remove = div()
        .id(SharedString::from(format!("conversation-file-remove-{ix}")))
        .debug_selector(move || format!("conversation-file-remove-{ix}"))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(z(FILE_REMOVE))
        .rounded_full()
        .cursor_pointer()
        .hover(|s| s.bg(c("hover")))
        .child(ui::icon(Icon::Close, 9.0, c("chip_foreground")))
        .tooltip(ui::tip(format!("Remove {name}")))
        .on_click(on_remove);
    div()
        .id(SharedString::from(format!("conversation-file-{ix}")))
        .debug_selector(move || format!("conversation-file-{ix}"))
        .group(GROUP)
        .flex()
        .flex_none()
        .items_center()
        .gap(z(space::TIGHT))
        .h(z(FILE_CHIP_HEIGHT))
        .pl(z(3.0))
        .pr(z(4.0))
        .rounded_full()
        // `chip` is the composer box's own `raised`, so a pill in that fill had no edge.
        .bg(tokens::tint(c("foreground"), tokens::Tint::Fill))
        .text_size(z(tokens::text::CAPTION))
        .text_color(c("chip_foreground"))
        .tooltip(ui::tip(chip.path.to_string_lossy().into_owned()))
        .child(div().flex().flex_none().items_center().justify_center().size(z(FILE_PICTURE)).rounded_full().overflow_hidden().child(picture))
        .child(div().flex_none().whitespace_nowrap().child(attach::short_name(&chip.name, FILE_NAME_CHARS)))
        .child(ui::hover_only(remove, GROUP))
}

/// The person's message as the bubble shows it: claude's `[Image #N]` placeholders dropped (the thumbnails show the
/// images) and each `<pasted_content>` block its own part.
fn bubble_segments(text: &str) -> Vec<Segment> {
    if let Some(late) = ktrlr_card::late_answer(text) {
        return late.said().into_iter().flat_map(|(words, answers)| [words.map(Segment::Text), answers.map(Segment::Caption)]).flatten().collect();
    }
    let mut segments = Vec::new();
    let words = |part: &str, segments: &mut Vec<Segment>| {
        let part = without_image_tokens(part);
        let part = part.trim();
        if !part.is_empty() {
            segments.push(Segment::Text(part.to_owned()));
        }
    };
    let mut rest = text;
    while let Some(start) = rest.find("<pasted_content") {
        let Some(open_end) = rest[start..].find('>').map(|e| start + e + 1) else { break };
        let Some(close) = rest[open_end..].find("</pasted_content>").map(|e| open_end + e) else { break };
        words(&rest[..start], &mut segments);
        let pasted = rest[open_end..close].trim_matches('\n');
        if !pasted.trim().is_empty() {
            segments.push(Segment::Pasted(pasted.to_owned()));
        }
        rest = &rest[close + "</pasted_content>".len()..];
    }
    words(rest, &mut segments);
    segments
}

fn without_image_tokens(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("[Image #") {
        let digits = rest[start + 8..].chars().take_while(char::is_ascii_digit).count();
        let end = start + 8 + digits;
        if digits > 0 && rest[end..].starts_with(']') {
            out.push_str(&rest[..start]);
            rest = rest[end + 1..].strip_prefix(' ').unwrap_or(&rest[end + 1..]);
        } else {
            out.push_str(&rest[..end]);
            rest = &rest[end..];
        }
    }
    out.push_str(rest);
    out
}

/// Raw text in a code block, at most `OUTPUT_LINES` lines, scrolling in the block past `CARD_CAP`.
fn code_block(key: &str, scroll: &ScrollHandle, raw: &str) -> impl IntoElement {
    let lines: Vec<&str> = raw.lines().collect();
    let hidden = lines.len().saturating_sub(OUTPUT_LINES);
    let shown = lines[..lines.len() - hidden].join("\n");
    div()
        .flex()
        .flex_col()
        .overflow_hidden()
        .rounded(z(tokens::radius::MD))
        .border_1()
        .border_color(c("border"))
        .bg(c("code"))
        .text_color(c("code_foreground"))
        .font_family(mono())
        .text_size(z(tokens::text::DETAIL))
        .child(capped(key, scroll, div().p(z(space::ROW)).child(shown)))
        .when(hidden > 0, |d| d.child(div().px(z(space::ROW)).pb(z(space::ROW)).text_color(c("dim")).child(format!("{hidden} more lines"))))
}

/// The `open` key of the turns before the last clear.
const BEFORE_CLEAR: &str = "before-clear";

/// How row `ix` draws around the newest clear at `cleared`: the rows above it fold behind one row in the first row's
/// place, or show dimmed under it when the person opened them.
#[derive(Debug, PartialEq, Eq)]
enum BeforeClear {
    After,
    Folded(usize),
    Hidden,
    OpenFirst(usize),
    Open,
}

fn before_clear(ix: usize, cleared: Option<usize>, open: bool) -> BeforeClear {
    match cleared.filter(|cleared| ix < *cleared) {
        None => BeforeClear::After,
        Some(cleared) if !open && ix == 0 => BeforeClear::Folded(cleared),
        Some(_) if !open => BeforeClear::Hidden,
        Some(cleared) if ix == 0 => BeforeClear::OpenFirst(cleared),
        Some(_) => BeforeClear::Open,
    }
}

/// What a view reads from all items at once. Found once per change of the conversation, not per draw: a long chat has
/// thousands of items, and reading them holds the daemon state's lock.
#[derive(Default)]
struct Facts {
    cleared: Option<usize>,
    /// The items that are the person's messages, for the message tracker.
    messages: Vec<usize>,
    /// The subagents the context line counts.
    subagents: Vec<session_info::Subagent>,
    /// Background shells, the dismissed ones too.
    shells: Vec<shells::Shell>,
    turn_cards: turn_card::Cards,
    senders: senders::Senders,
}

impl Facts {
    fn of(c: &daemon::Conversation) -> Self {
        #[cfg(test)]
        tests::FACTS_READ.set(tests::FACTS_READ.get() + 1);
        let stopped = session_info::stopped(&c.view);
        let messages = c.items.iter().enumerate().filter(|(_, i)| i["kind"] == "user" && !is_subagents(i)).map(|(ix, _)| ix).collect();
        Facts {
            cleared: last_clear(&c.items),
            messages,
            subagents: session_info::shown(session_info::lineage(&c.items, stopped)),
            shells: shells::shells(&c.items, stopped),
            turn_cards: turn_card::Cards::of(&c.items, &c.view),
            senders: senders::Senders::of(&c.items),
        }
    }
}

/// The index of the newest "Context cleared" row: the turns above it are ones the agent no longer sees.
fn last_clear(items: &[Value]) -> Option<usize> {
    items.iter().rposition(|i| i["kind"] == "event" && i["event"]["kind"] == "cleared")
}

fn before_clear_label(cleared: usize) -> String {
    let rows = if cleared == 1 { "1 earlier row".to_owned() } else { format!("{cleared} earlier rows") };
    format!("{rows} from before the clear; the agent no longer sees them")
}

/// `label · 19:11` when the row knows when it happened.
fn with_clock(label: &str, item: &Value) -> String {
    match item["started_at"].as_u64().and_then(|at| i64::try_from(at).ok()) {
        Some(at) => format!("{label} \u{b7} {}", ui::time::clock_ms(at)),
        None => label.to_owned(),
    }
}

/// A rule across the feed with a dim label in its middle.
fn divider(label: String) -> Div {
    let rule = || div().flex_1().h(px(1.0)).bg(c("border"));
    div().flex().items_center().gap(z(space::BLOCK)).min_h(z(DIM_ROW)).text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(rule()).child(label).child(rule())
}

fn turn_clock(id: impl Into<ElementId>, started_at: u64) -> impl IntoElement {
    div().flex_none().text_color(c("dim")).child(ui::time::live_clock(id, started_at))
}

/// Whether the agent in `view` (a `conversation.show` answer) has a turn to interrupt.
/// Whether a turn runs: the agent says what it is doing.
fn live(view: &Value) -> bool {
    view["activity"].is_string()
}

fn interruptible(view: &Value) -> bool {
    view["view"] == "conversation" && matches!(view["status"].as_str(), Some("working" | "starting" | "blocked"))
}

/// The plan of claude's ExitPlanMode call, the one tool that asks to leave plan mode.
fn plan_of(tool: &Value) -> Option<&str> {
    (tool["name"] == "ExitPlanMode").then(|| tool["input"]["plan"].as_str()).flatten()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PlanAnswer {
    Approve,
    AcceptEdits,
    KeepPlanning,
}

/// The `conversation.answer` params for a plan card's button. Keep planning declines with the person's note, or a
/// plain request to keep planning, as claude's own prompt does.
fn plan_answer(request: &str, answer: PlanAnswer, note: &str) -> Value {
    match answer {
        PlanAnswer::Approve => json!({ "request": request, "allow": true }),
        PlanAnswer::AcceptEdits => json!({ "request": request, "allow": true, "mode": "acceptEdits" }),
        PlanAnswer::KeepPlanning => {
            let message = if note.is_empty() { "The person wants to keep planning.".to_owned() } else { format!("The person wants to keep planning: {note}") };
            json!({ "request": request, "allow": false, "message": message })
        }
    }
}

/// End, or Cmd+Down (Ctrl+End off macOS), in an empty composer jumps to the latest message: there the keys would move
/// nothing.
/// The shared scroll bar over the feed's right edge, painted after the rows so they never cover
/// its thumb. It always shows, as a terminal pane's does (Hayden, t-v5687fjn), not only while the
/// feed scrolls.
fn feed_scrollbar(list: &ListState) -> Div {
    div().absolute().inset_0().child(gpui_base::Scrollbar::vertical(list).id("conversation-scrollbar").mode(gpui_base::ScrollbarMode::Always).viewport_from_layout())
}

fn jumps_on(keystroke: &Keystroke) -> bool {
    let m = &keystroke.modifiers;
    match keystroke.key.as_str() {
        "end" => !m.modified() || (m.control && !m.alt && !m.shift && !m.platform),
        "down" => m.platform && !m.alt && !m.shift && !m.control,
        _ => false,
    }
}

/// Alt+Up and Alt+Down go to the person's message before (`true`) or after the one the feed is at.
fn steps_message(keystroke: &Keystroke) -> Option<bool> {
    let m = &keystroke.modifiers;
    match keystroke.key.as_str() {
        key @ ("up" | "down") if m.alt && !m.control && !m.shift && !m.platform => Some(key == "up"),
        _ => None,
    }
}

/// How the composer shows a permission mode: its words, what it lets the agent do, whether Shift+Tab steps through it,
/// and whether it lets the agent act with no question (drawn in the warning tone).
#[derive(Clone, Debug, PartialEq)]
struct ModeInfo {
    label: SharedString,
    hint: SharedString,
    cycles: bool,
    risky: bool,
}

/// How the view's agent shows `mode`: the daemon's `mode_info` entry for it, else the app's own table.
fn mode_info(view: &Value, mode: &str) -> ModeInfo {
    let sent = view["mode_info"].as_array().into_iter().flatten().find(|i| i["value"] == mode);
    match sent {
        Some(i) => ModeInfo {
            label: i["label"].as_str().unwrap_or(mode).to_owned().into(),
            hint: i["hint"].as_str().unwrap_or_default().to_owned().into(),
            cycles: i["cycles"].as_bool().unwrap_or_default(),
            risky: i["risky"].as_bool().unwrap_or_default(),
        },
        None => known_mode_info(view["agent"].as_str().unwrap_or_default(), mode),
    }
}

/// claude's and codex's modes by the word their CLI uses (both have an `auto`), for a daemon older than `mode_info`.
/// A mode the app does not know yet shows as its word.
fn known_mode_info(agent: &str, mode: &str) -> ModeInfo {
    let info = |label: &'static str, hint: &'static str, cycles, risky| ModeInfo { label: label.into(), hint: hint.into(), cycles, risky };
    match (agent, mode) {
        (_, "default") => info("Default", "asks before edits and commands", true, false),
        (_, "acceptEdits") => info("Accept edits", "edits files without asking", true, false),
        (_, "plan") => info("Plan", "reads and plans, changes nothing", true, false),
        ("codex", "auto") => info("Auto", "edits the workspace, asks for more", true, false),
        (_, "auto") => info("Auto", "decides when to ask", false, false),
        (_, "dontAsk") => info("Don't ask", "denies what it would ask about", false, false),
        (_, "bypassPermissions") => info("Bypass permissions", "never asks", false, true),
        (_, "read-only") => info("Read only", "asks before any change", true, false),
        (_, "full-access") => info("Full access", "no sandbox, never asks", false, true),
        _ => ModeInfo { label: mode.to_owned().into(), hint: SharedString::default(), cycles: false, risky: false },
    }
}

fn modes_of(view: &Value) -> Vec<&str> {
    view["modes"].as_array().into_iter().flatten().filter_map(Value::as_str).collect()
}

/// How a composer chip draws: quiet, the model's a step brighter, the permission mode behind its shield, or a run's
/// status with its mark on the status's wash (the subagents chip while one runs or after one failed, t-hzkephj5). `Needs` waits for
/// the person, in the colour of what waits for them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ChipLook {
    Quiet,
    Model,
    Mode { risky: bool },
    Status(crate::status::RunStatus),
    Needs,
}

/// The composer menus that hang from a chip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ChipMenu {
    Mode,
    Model,
    /// The context line's subagents chip.
    Subagents,
    /// The context line's background shells chip: a popover of its own, not a menu.
    Shells,
    /// The context line's chip of what the agent's extensions show, with a popover of its own too.
    Widgets,
    /// The context line's chip of the questions the agent went on without. Its card stays while the person reads or types, so it is
    /// never the open `chip_menu` (`LaterAsks::is_open`).
    Questions,
}

impl ChipMenu {
    fn anchor(self) -> &'static str {
        match self {
            ChipMenu::Mode => "conversation-mode",
            ChipMenu::Model => "conversation-model",
            ChipMenu::Subagents => "conversation-subagents",
            ChipMenu::Shells => "conversation-shells",
            ChipMenu::Widgets => "conversation-widgets",
            ChipMenu::Questions => "conversation-questions",
        }
    }

    fn menu_id(self) -> &'static str {
        match self {
            ChipMenu::Mode => "conversation-mode-menu",
            ChipMenu::Model => "conversation-model-menu",
            ChipMenu::Subagents => "conversation-subagents-menu",
            ChipMenu::Shells => "conversation-shells-menu",
            ChipMenu::Widgets => "conversation-widgets-menu",
            ChipMenu::Questions => "conversation-questions-card",
        }
    }
}

fn menu_entries(menu: ChipMenu, view: &Value, items: &[Value], rows: &session_info::Rows) -> Vec<ui::MenuEntry> {
    match menu {
        ChipMenu::Mode => mode_entries(view),
        ChipMenu::Model => model_entries(view),
        ChipMenu::Subagents => {
            let subagents = rows.of(session_info::lineage(items, session_info::stopped(view)));
            session_info::subagent_entries(session_info::shown(subagents), view["model"].as_str())
        }
        ChipMenu::Shells | ChipMenu::Widgets | ChipMenu::Questions => Vec::new(),
    }
}

/// The models the agent listed.
fn model_choices(view: &Value) -> &[Value] {
    view["models"].as_array().map_or(&[], Vec::as_slice)
}

/// The listed model that `name` (as the view's `model` gives it) is: by its value, or by the id it runs as.
fn current_choice(view: &Value) -> Option<&Value> {
    let name = view["model"].as_str()?;
    model_choices(view).iter().find(|m| m["value"] == name || m["resolved"] == name)
}

/// "High", "Extra high": an effort level as the chip and menu say it.
fn effort_label(level: &str) -> String {
    let words = if level == "xhigh" { "extra high" } else { level };
    let mut chars = words.chars();
    chars.next().map(|first| first.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

/// A listed model's name: its label, or for an alias whose label does not name its model ("Default (recommended)"),
/// the label's first words with the model the agent says it runs: "Default (Opus 5.5)".
fn choice_label(choice: &Value) -> Option<String> {
    let label = choice["label"].as_str()?;
    Some(match choice["runs"].as_str() {
        Some(runs) => format!("{} ({runs})", label.split_once(" (").map_or(label, |(head, _)| head)),
        None => label.to_owned(),
    })
}

/// The chip's words: "Opus 4.8 \u{b7} High". The model's name is the listed one, or the agent's own word for it when it
/// is not listed; the effort is left out when none is known.
fn model_label(view: &Value) -> SharedString {
    let name = match (current_choice(view).and_then(choice_label), view["model"].as_str()) {
        (Some(label), _) => label,
        (None, Some(model)) => model.to_owned(),
        (None, None) => "Model".to_owned(),
    };
    match view["effort"].as_str() {
        Some(effort) => format!("{name} \u{b7} {}", effort_label(effort)).into(),
        None => name.into(),
    }
}

/// The model chip's tooltip: what it does, or why it cannot open yet. The agent lists its models over its own
/// protocol once its process runs, which the view starts when it opens.
fn model_tip(view: &Value, can_write: bool) -> String {
    if !can_write {
        return "Model: switch to the conversation view to change it".to_owned();
    }
    if !model_choices(view).is_empty() {
        return "Model and effort".to_owned();
    }
    match (view["status"].as_str(), view["error"].as_str()) {
        (Some("starting"), _) => "Model: the agent is starting; its models show in a moment".to_owned(),
        (Some("stopped"), Some(error)) => format!("Model: the agent isn't running, so it can't list its models ({error})"),
        (Some("stopped"), None) => "Model: the agent isn't running, so it can't list its models; send a message to start it".to_owned(),
        _ => "Model: the agent didn't list its models, so it can't be changed here".to_owned(),
    }
}

/// The model menu: every model the agent listed, then the effort levels of the current one, each with the current one checked.
fn model_entries(view: &Value) -> Vec<ui::MenuEntry> {
    let current = current_choice(view);
    let mut entries: Vec<ui::MenuEntry> = model_choices(view)
        .iter()
        .filter_map(|m| Some(ui::MenuEntry::item(format!("model:{}", m["value"].as_str()?), choice_label(m)?, None, current.is_some_and(|c| c["value"] == m["value"]))))
        .collect();
    let efforts: Vec<&str> = current.and_then(|c| c["efforts"].as_array()).into_iter().flatten().filter_map(Value::as_str).collect();
    if !efforts.is_empty() {
        entries.push(ui::MenuEntry::Separator);
        entries.push(ui::MenuEntry::Label("Effort".into()));
        entries.extend(efforts.into_iter().map(|e| ui::MenuEntry::item(format!("effort:{e}"), effort_label(e), None, view["effort"] == e)));
    }
    entries
}

/// The mode menu: every mode the agent offers, the current one checked. The risky ones come last, under a divider
/// and behind the struck shield the chip wears for them.
fn mode_entries(view: &Value) -> Vec<ui::MenuEntry> {
    let current = view["mode"].as_str();
    let (risky, safe): (Vec<_>, Vec<_>) = modes_of(view).into_iter().map(|mode| (mode, mode_info(view, mode))).partition(|(_, info)| info.risky);
    let divider = (!risky.is_empty() && !safe.is_empty()).then_some(ui::MenuEntry::Separator);
    let entry = |(mode, info): (&str, ModeInfo)| {
        let icon = if info.risky { Icon::ShieldOff } else { Icon::Shield };
        ui::MenuEntry::item(mode.to_owned(), info.label, Some(icon), current == Some(mode)).hint(info.hint)
    };
    safe.into_iter().map(entry).chain(divider).chain(risky.into_iter().map(entry)).collect()
}

/// The mode Shift+Tab moves to, as claude's own Shift+Tab does: the next of the everyday modes, wrapping. A risky mode
/// is never one step away: it takes a pick from the menu.
fn next_mode(view: &Value) -> Option<&str> {
    if view["view"] != "conversation" {
        return None;
    }
    let cycle: Vec<&str> = modes_of(view).into_iter().filter(|m| mode_info(view, m).cycles).collect();
    let at = view["mode"].as_str().and_then(|m| cycle.iter().position(|c| *c == m));
    cycle.get(at.map_or(0, |i| i + 1) % cycle.len().max(1)).copied()
}

/// Backspace alone: in an empty composer it takes the last attachment chip.
fn is_backspace(keystroke: &Keystroke) -> bool {
    keystroke.key == "backspace" && !keystroke.modifiers.modified()
}

/// Cmd+V (Ctrl+V off macOS), where `secondary` says whether that modifier is down.
/// Why files were not attached, from what `ConversationView::attach` answers.
pub fn refusals(answer: &Value) -> Vec<String> {
    answer["refused"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect()
}

fn is_paste(keystroke: &Keystroke, secondary: bool) -> bool {
    let m = keystroke.modifiers;
    keystroke.key == "v" && secondary && !(m.shift || m.alt)
}

/// Whether the view takes a message: the agent shows in the conversation view and has one.
fn writable(view: &Value) -> bool {
    view["view"] == "conversation" && view["agent"].as_str().is_some_and(|agent| !agent.is_empty())
}

/// The host's words on why it turned a guest's answer down: a sentence, so a name's limit would cut it.
fn refusal_words(note: &str) -> String {
    crate::sharing::state::clean_message(note)
}

#[cfg(test)]
pub(crate) fn refusal_words_for_test(note: &str) -> String {
    refusal_words(note)
}

/// Why the agent asks, in its own words (codex's `reason`), as a line under the call while it asks. Labelled as the agent's, so it never reads as
/// ktrlr's. The daemon keeps it to one plain line.
fn ask_reason(id: &str, tool: &Value) -> Option<Stateful<Div>> {
    let reason = tool["reason"].as_str().filter(|reason| !reason.trim().is_empty())?;
    let at = format!("conversation-ask-reason-{id}");
    Some(
        div()
            .id(SharedString::from(at.clone()))
            .debug_selector(move || at.clone())
            .flex()
            .gap(z(space::HAIR))
            .px(z(8.0))
            .text_size(z(tokens::text::DETAIL))
            .child(div().flex_none().text_color(c("dim")).child("The agent says:"))
            .child(div().flex_1().min_w_0().text_color(c("foreground")).child(format!("\u{201C}{reason}\u{201D}"))),
    )
}

/// Who settled an ask that someone other than the host answered: a guest through a share. The host's own answers carry no name.
fn answered_by_words(tool: &Value) -> Option<String> {
    let name = crate::sharing::state::clean_text(tool["answered_by"]["name"].as_str()?);
    match tool["status"].as_str() {
        Some("asking") | None => None,
        Some("denied") => Some(format!("Declined by {name}")),
        Some(_) => Some(format!("Allowed by {name}")),
    }
}

#[cfg(test)]
pub(crate) fn answered_by_words_for_test(tool: &Value) -> Option<String> {
    answered_by_words(tool)
}

/// What Decline sends: no answers, so the agent learns the person chose not to answer, and its turn goes on.
pub fn decline_answer(request: &str) -> Value {
    json!({ "request": request, "allow": false, "message": "The person declined to answer." })
}

/// Esc in the composer interrupts a working agent, as it does in the agent's own terminal, and stops a person's
/// running `!` command first.
fn interrupts_on(keystroke: &Keystroke, view: &Value, items: &[Value]) -> bool {
    keystroke.key == "escape" && !keystroke.modifiers.modified() && (interruptible(view) || shell_runs(items))
}

/// The command of a Reply that starts with `!`, as in Claude Code's bash mode; `!` alone is a message.
fn shell_command(text: &str) -> Option<&str> {
    text.trim().strip_prefix('!').map(str::trim).filter(|command| !command.is_empty())
}

/// Where a `!` command of `session` (a `session.list` record) runs, and when its agent sees it.
fn shell_hint_words(session: &Value) -> String {
    let folder = session["path"].as_str().and_then(|p| p.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next()).filter(|f| !f.is_empty()).unwrap_or("the checkout");
    let machine = session["machine"].as_str().filter(|m| !m.is_empty()).unwrap_or("local");
    format!("Shell command: runs in {folder} on {machine}. The agent sees it with your next message.")
}

/// A person's `!` command row (`conversation.shell`), not the agent's own tool call.
fn is_person_shell(item: &Value) -> bool {
    item["kind"] == "tool" && item["tool"]["name"] == "!"
}

fn shell_runs(items: &[Value]) -> bool {
    items.iter().any(|item| is_person_shell(item) && item["tool"]["status"] == "running")
}

/// The highlight over the pane while files are dragged onto it: laid over the pane, so nothing moves.
fn drop_zone() -> impl IntoElement {
    div()
        .absolute()
        .inset_0()
        .invisible()
        .group_drag_over::<ExternalPaths>(DROP_GROUP, |style| style.visible())
        .flex()
        .items_center()
        .justify_center()
        .rounded(z(tokens::radius::XL))
        .border_2()
        .border_color(c(crate::settings::DRAG))
        .bg(tokens::tint(c(crate::settings::DRAG), tokens::Tint::Wash))
        .text_size(z(tokens::text::TITLE))
        .text_color(c("foreground"))
        .child("Drop to attach")
}

/// Fills its parent and keeps one side of its size in `kept`. A change draws the window again, since the frame that
/// measured it was drawn with the old one.
fn measured(kept: &std::rc::Rc<Cell<Pixels>>, side: fn(Size<Pixels>) -> Pixels) -> impl IntoElement {
    let kept = std::rc::Rc::clone(kept);
    canvas(
        move |bounds, window, _| {
            let now = side(bounds.size);
            if kept.replace(now) != now {
                // A refresh asked for while the frame draws is dropped (`Window::refresh`).
                window.on_next_frame(|window, _| window.refresh());
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .size_full()
}

impl Render for ConversationView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _view = crate::bench::view("chat", cx);
        if std::mem::take(&mut self.pending_send) {
            self.send(window, cx);
        }
        if std::mem::take(&mut self.queue.wants_queue) {
            self.queue_or_send(window, cx);
        }
        self.composer.update(cx, |s, _| s.set_editor_style(ui::input_style()));
        let placeholder = daemon::with_conversation(&self.session, &self.agent, |c| c.map(|c| queue::placeholder(&c.view)));
        if let Some(words) = placeholder.filter(|words| *words != self.placeholder) {
            self.placeholder.clone_from(&words);
            self.composer.update(cx, |s, cx| s.set_placeholder(words, window, cx));
        }
        self.sync_list();
        self.sync_proposals(cx);
        self.refresh_find(cx);
        self.leave_hidden_tracker(window, cx);
        let padding = self.lane_padding();
        if padding != self.seen_padding {
            self.seen_padding = padding;
            self.list.remeasure();
        }
        let measure = measured(&self.pane_width, |size| size.width);
        let Some(view) = daemon::with_conversation(&self.session, &self.agent, |c| c.map(|c| c.view.clone())) else {
            let note = ui::load_note("conversation-load", &self.load, |_| false, "", ui::Place::Pane);
            return div().id("conversation-view").size_full().children(note).into_any_element();
        };
        let agent = view["agent"].as_str().unwrap_or_default();
        let guest_empty = self.guest.is_some() && daemon::with_conversation(&self.session, &self.agent, |c| c.is_some_and(|c| c.items.is_empty())) && !self.has_proposal_rows();
        let body: AnyElement = if guest_empty {
            div().id("conversation-guest-empty").flex_1().min_h_0().child(ui::empty_state("Nothing has been said yet", None)).into_any_element()
        } else if agent.is_empty() {
            ui::empty_state("No conversation view for this agent", Some("Only claude, codex and pi sessions and chats can show their agent as a conversation so far.".into())).into_any_element()
        } else if view["view"] != "conversation" {
            ui::empty_state("The agent is going back to its terminal", Some("This pane shows it as soon as it runs again.".into())).into_any_element()
        } else if self.is_new_chat(&view, cx) {
            let hint = "Type @ for a file, / for a command or ! for a shell command.";
            div()
                .id("conversation-new")
                .debug_selector(|| "conversation-new".into())
                .flex_1()
                .min_h_0()
                .child(ui::empty_state(format!("New chat with {}", crate::programs::name(agent)), Some(hint.into())))
                .into_any_element()
        } else {
            if self.list.is_following_tail() {
                self.unseen = 0;
            }
            div()
                .id("conversation-items")
                .debug_selector(|| "conversation-items".into())
                .relative()
                .flex_1()
                .min_h_0()
                .child(measured(&self.feed_height, |size| size.height))
                .child({
                    let kept = std::rc::Rc::clone(&self.feed_bounds);
                    canvas(move |bounds, _, _| kept.set(bounds), |_, _, _, _| {}).absolute().size_full()
                })
                .child(list(self.list.clone(), cx.processor(|this, ix, window, cx| this.render_item_at(ix, window, cx))).size_full())
                .children(self.tracker_strip(window, cx))
                .child(feed_scrollbar(&self.list))
                .children(self.jump_button(cx))
                .children(self.find_bar(cx))
                .into_any_element()
        };
        let error = self.error.clone().or_else(|| daemon::with_conversation(&self.session, &self.agent, |c| agent_error(&view, c.map_or(&[], |c| &c.items)).map(str::to_owned)));
        let can_write = self.guest.is_none() && writable(&view);
        let error = error
            .map(|error| div().debug_selector(|| "conversation-error".into()).flex_none().px(padding).py(z(space::STACK)).text_size(z(tokens::text::DETAIL)).text_color(ui::danger()).child(error));
        let composer_area = self.guest.is_none().then(|| {
            div()
                .id("conversation-composer-area")
                .debug_selector(|| "conversation-composer-area".into())
                .flex_none()
                .px(padding)
                .pb(z(space::TOP))
                .flex()
                .flex_col()
                .gap(z(space::STACK))
                .children(self.queue_strip(&view, cx))
                .children(self.host_typing_line())
                .child(self.composer_box(&view, can_write, cx))
                .child(self.context_line(&view, can_write, cx))
        });
        let root = div().id("conversation-view").group(DROP_GROUP).relative().size_full().flex().flex_col().bg(c("surface")).child(measure);
        let root = if self.guest.is_some() { root.child(body).children(error) } else { root.child(self.header(&view, cx)).child(body).children(error).children(composer_area) };
        let questions = if self.guest.is_none() { self.questions_popover(cx) } else { None };
        root.children(questions)
            .children(self.chip_menu(&view, cx))
            .children(self.completion_popup(cx))
            .children(self.quote_pick_button(cx))
            .when(can_write, |d| d.on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| this.add_files(paths.paths().to_vec(), cx))).child(drop_zone()))
            .into_any_element()
    }
}

/// A chat shaped like the one that stopped partway after a restart (t-mbizd9rv), with made-up text: 613 rows of
/// turns (a message, thinking, tool calls, a reply), two `/clear`s, hook wakes, an attached image at row 185 and a
/// tool's image at row 188, where the cut-off view ended.
#[cfg(test)]
pub(crate) fn long_chat_fixture() -> Value {
    const ROWS: usize = 613;
    let at = |ix: usize| 1_797_000_000_000u64 + ix as u64 * 30_000;
    let mut items = Vec::with_capacity(ROWS);
    let mut turn = 0;
    while items.len() < ROWS {
        let ix = items.len();
        let item = match ix {
            42 | 442 => json!({"id": format!("clear-{ix}"), "kind": "event", "event": {"kind": "cleared", "summary": "Context cleared"}}),
            185 => json!({"id": "local-21", "kind": "user", "text": "Can the logo have a darker background?",
                "images": [{"id": "file-0000000000000001", "name": "logo.png", "media_type": "image/png", "path": "/demo/attachments/001/logo.png", "available": true}]}),
            188 => json!({"id": "toolu-read-188", "kind": "tool", "tool": {"name": "Read", "input": {"file_path": "/demo/logo.png"}, "status": "completed", "kind": "read"},
                "images": [{"id": "img-0000000000000002", "name": "Image", "media_type": "image/jpeg", "available": true}]}),
            _ if ix % 97 == 50 => json!({"id": format!("hook-{ix}"), "kind": "event", "event": {"kind": "hook", "summary": "Woken: a task is ready"}}),
            _ => {
                turn += 1;
                match turn % 6 {
                    0 => json!({"id": format!("local-u{ix}"), "kind": "user", "text": format!("Message {ix}")}),
                    1 => json!({"id": format!("msg-{ix}:0"), "kind": "thinking"}),
                    2 | 3 => {
                        json!({"id": format!("toolu-{ix}"), "kind": "tool", "tool": {"name": "Bash", "input": {"command": format!("echo {ix}")}, "output": format!("{ix}\n"), "status": "completed", "kind": "execute"}})
                    }
                    4 => json!({"id": format!("msg-{ix}:1"), "kind": "thinking"}),
                    _ => json!({"id": format!("msg-{ix}:2"), "kind": "assistant", "text": format!("Reply {ix} with a table\n\n| a | b |\n|---|---|\n| {ix} | done |")}),
                }
            }
        };
        let mut item = item;
        item["started_at"] = json!(at(ix));
        item["ended_at"] = json!(at(ix) + 1_000);
        items.push(item);
    }
    Value::Array(items)
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_slash_runs_row_says_the_time_of_its_subagents() {
        let mut row = json!({"id": "run-w", "kind": "tool", "started_at": 1_000, "ended_at": 1_000, "tool": {"name": "subagent", "kind": "agent", "status": "done", "input": {},
            "subagents": [{"id": "0", "title": "Say late", "status": "running", "started_at": 1_000}]}});
        assert_eq!(summarize_run(&[row.clone()]).text, "Worked \u{b7} 1 subagent in the background");
        row["tool"]["subagents"][0]["status"] = json!("done");
        row["tool"]["subagents"][0]["ended_at"] = json!(20_000);
        assert_eq!(summarize_run(&[row]).text, "1 subagent \u{b7} 19s");
    }

    #[test]
    fn an_unavailable_image_reads_by_who_looks_and_whether_the_host_gave_a_note() {
        use super::{Unavailable, unavailable_look};
        assert_eq!(unavailable_look(None, false), Unavailable::Chip("Image not available".to_owned()));
        assert_eq!(unavailable_look(Some("Image not shared: too large"), true), Unavailable::Boxed(Some("Image not shared: too large".to_owned())));
        assert_eq!(unavailable_look(Some("Image not shared: too large"), false), Unavailable::Chip("Image not shared: too large".to_owned()));
        assert_eq!(unavailable_look(None, true), Unavailable::Boxed(None), "bytes on their way wait in the box, with no words");
        assert_eq!(unavailable_look(Some(""), true), Unavailable::Boxed(None));
    }

    // Not `super::*`: gpui's glob import brings its own `test` attribute.
    use super::{
        ChipMenu, PlanAnswer, RunLine, Segment, ToolKind, bubble_segments, depth_in_run, edit_counts, edit_files, feed_scrollbar, gap_before, interrupts_on, is_backspace, is_paste, is_shift_tab,
        is_titled_by_command, jumps_on, known_mode_info, markdown_to_plain, menu_entries, mode_entries, mode_info, model_entries, model_label, next_mode, plan_answer, plan_of, run_bounds,
        run_overview, shell_command, shell_hint_words, shorten_cd, skill_loaded, skill_text, summarize_run, tool_header, tool_summary, words_width, writable,
    };
    use gpui::Keystroke;
    use serde_json::{Value, json};

    fn claude_models() -> serde_json::Value {
        json!({"view": "conversation", "agent": "claude", "model": "claude-opus-4-8", "effort": "high", "models": [
            {"value": "opus", "label": "Opus 4.8", "resolved": "claude-opus-4-8", "efforts": ["low", "high", "xhigh"]},
            {"value": "haiku", "label": "Haiku 4"}
        ]})
    }

    #[test]
    fn the_model_chip_names_the_listed_model_and_the_effort() {
        assert_eq!(model_label(&claude_models()), "Opus 4.8 \u{b7} High", "a model the agent runs as its resolved id is found by it");
        assert_eq!(model_label(&json!({"model": "gpt-6"})), "gpt-6", "an unlisted model shows as its word");
        assert_eq!(model_label(&json!({"model": "haiku", "effort": "xhigh", "models": [{"value": "haiku", "label": "Haiku 4"}]})), "Haiku 4 \u{b7} Extra high");
        assert_eq!(model_label(&json!({"models": [{"value": "haiku", "label": "Haiku 4"}]})), "Model", "a list with no current model still opens");
        assert_eq!(model_label(&json!({"view": "conversation"})), "Model", "nothing known yet: the chip keeps its place");
        assert_eq!(super::model_tip(&claude_models(), true), "Model and effort");
        assert!(super::model_tip(&json!({"status": "starting"}), true).contains("starting"));
        assert!(super::model_tip(&json!({"status": "stopped", "error": "claude: not found"}), true).contains("claude: not found"), "a failed start says why");
        assert!(super::model_tip(&json!({"status": "idle"}), true).contains("didn't list"));
        assert!(super::model_tip(&claude_models(), false).contains("switch to the conversation view"));
    }

    #[test]
    fn an_alias_that_does_not_name_its_model_shows_the_model_the_agent_says_it_runs() {
        let view = json!({"model": "claude-opus-5-5", "models": [
            {"value": "default", "label": "Default (recommended)", "resolved": "claude-opus-5-5", "runs": "Opus 5.5"},
            {"value": "opus", "label": "Opus 5.5", "resolved": "claude-opus-5-5"}
        ]});
        assert_eq!(model_label(&view), "Default (Opus 5.5)", "the running id finds the first listed choice, the default");
        let labels: Vec<String> = model_entries(&view)
            .iter()
            .filter_map(|e| match e {
                crate::ui::MenuEntry::Item { label, .. } => Some(label.to_string()),
                _ => None,
            })
            .collect();
        assert_eq!(labels, ["Default (Opus 5.5)", "Opus 5.5"]);
        let unnamed = json!({"model": "default", "models": [{"value": "default", "label": "Default (recommended)"}]});
        assert_eq!(model_label(&unnamed), "Default (recommended)", "an agent that does not say keeps its label");
    }

    #[test]
    fn the_model_menu_lists_the_models_then_the_current_ones_efforts_with_the_current_ones_checked() {
        let view = claude_models();
        let rows: Vec<String> = model_entries(&view)
            .iter()
            .map(|e| match e {
                crate::ui::MenuEntry::Item { id, checked, .. } => format!("{id}{}", if *checked { "*" } else { "" }),
                crate::ui::MenuEntry::Label(l) => l.to_string(),
                _ => "-".to_owned(),
            })
            .collect();
        assert_eq!(rows, ["model:opus*", "model:haiku", "-", "Effort", "effort:low", "effort:high*", "effort:xhigh"]);
        let no_efforts = json!({"model": "haiku", "models": claude_models()["models"].clone()});
        assert!(model_entries(&no_efforts).iter().all(|e| !matches!(e, crate::ui::MenuEntry::Label(_))), "a model with no effort levels offers none");
        assert!(menu_entries(ChipMenu::Model, &json!({"view": "conversation"}), &[], &Default::default()).is_empty());
    }

    #[test]
    fn the_mode_menu_lists_the_agents_modes_and_checks_the_current_one() {
        let view = json!({"view": "conversation", "agent": "claude", "mode": "plan", "modes": ["default", "acceptEdits", "plan", "bypassPermissions"]});
        let rows: Vec<String> = mode_entries(&view)
            .into_iter()
            .map(|e| match e {
                crate::ui::MenuEntry::Item { label, checked, icon, .. } => format!("{label}{} {icon:?}", if checked { "*" } else { "" }),
                crate::ui::MenuEntry::Separator => "-".to_owned(),
                other => panic!("only items and the divider: {other:?}"),
            })
            .collect();
        assert_eq!(
            rows,
            ["Default Some(Shield)", "Accept edits Some(Shield)", "Plan* Some(Shield)", "-", "Bypass permissions Some(ShieldOff)"],
            "the risky mode sits under a divider, behind the struck shield"
        );
        let codex = json!({"view": "conversation", "agent": "codex", "mode": "auto", "modes": ["full-access", "read-only", "auto"]});
        let ids: Vec<String> = mode_entries(&codex).into_iter().filter_map(|e| if let crate::ui::MenuEntry::Item { id, .. } = e { Some(id.to_string()) } else { None }).collect();
        assert_eq!(ids, ["read-only", "auto", "full-access"], "a risky mode goes last wherever the agent lists it");
        let safe = json!({"view": "conversation", "agent": "claude", "modes": ["default", "plan"]});
        assert!(mode_entries(&safe).iter().all(|e| matches!(e, crate::ui::MenuEntry::Item { .. })), "no divider without a risky mode");
        assert!(known_mode_info("claude", "bypassPermissions").risky && known_mode_info("codex", "full-access").risky && !known_mode_info("claude", "plan").risky);
        assert_eq!(known_mode_info("claude", "someNewMode").label, "someNewMode", "a mode the app does not know shows as its word");
        assert!(mode_entries(&json!({"view": "conversation"})).is_empty(), "pi offers no modes");
    }

    #[test]
    fn the_daemons_mode_labels_win_over_the_apps_own() {
        let sent = json!([
            {"value": "plan", "label": "Planning", "hint": "thinks first", "cycles": false, "risky": true},
            {"value": "default", "label": "Ask", "hint": "", "cycles": true, "risky": false},
        ]);
        let view = json!({"view": "conversation", "agent": "claude", "mode": "default", "modes": ["default", "plan", "acceptEdits"], "mode_info": sent});
        let info = mode_info(&view, "plan");
        assert_eq!((info.label.as_ref(), info.hint.as_ref(), info.cycles, info.risky), ("Planning", "thinks first", false, true));
        assert_eq!(mode_info(&view, "acceptEdits").label, "Accept edits", "a mode the daemon did not describe falls back to the app's table");
        assert_eq!(next_mode(&view), Some("acceptEdits"), "Shift+Tab follows the daemon's cycles flag");
        let older = json!({"view": "conversation", "agent": "claude", "mode": "plan", "modes": ["plan"]});
        assert_eq!(mode_info(&older, "plan").label, "Plan", "a daemon older than mode_info gets the app's table");
    }

    #[test]
    fn backspace_and_paste_are_told_by_their_modifiers() {
        fn key(text: &'static str) -> gpui::Keystroke {
            gpui::Keystroke::parse(text).unwrap()
        }
        assert!(is_backspace(&key("backspace")));
        assert!(!is_backspace(&key("alt-backspace")) && !is_backspace(&key("cmd-backspace")));
        assert!(is_paste(&key("cmd-v"), true));
        assert!(!is_paste(&key("cmd-v"), false) && !is_paste(&key("cmd-shift-v"), true) && !is_paste(&key("cmd-c"), true));
    }

    #[test]
    fn only_a_conversation_view_with_an_agent_takes_files() {
        assert!(writable(&json!({"view": "conversation", "agent": "claude"})));
        assert!(!writable(&json!({"view": "terminal", "agent": "claude"})) && !writable(&json!({"view": "conversation", "agent": ""})));
    }

    #[test]
    fn shift_tab_steps_through_the_everyday_modes_and_never_into_a_risky_one() {
        let claude = |mode: &str| json!({"view": "conversation", "agent": "claude", "mode": mode, "modes": ["default", "acceptEdits", "plan", "auto", "dontAsk", "bypassPermissions"]});
        assert_eq!(next_mode(&claude("default")), Some("acceptEdits"));
        assert_eq!(next_mode(&claude("acceptEdits")), Some("plan"));
        assert_eq!(next_mode(&claude("plan")), Some("default"));
        assert_eq!(next_mode(&claude("bypassPermissions")), Some("default"), "out of a mode outside the cycle, back to its start");
        let codex = |mode: &str| json!({"view": "conversation", "agent": "codex", "mode": mode, "modes": ["read-only", "auto", "full-access"]});
        assert_eq!(next_mode(&codex("read-only")), Some("auto"));
        assert_eq!(next_mode(&codex("auto")), Some("read-only"));
        assert_eq!(next_mode(&claude("auto")), Some("default"), "claude's auto is not one step from its neighbours");
        assert_eq!(next_mode(&json!({"view": "conversation", "modes": []})), None);
        assert_eq!(next_mode(&json!({"view": "terminal", "mode": "plan", "modes": ["default", "plan"]})), None);
        assert!(is_shift_tab(&Keystroke::parse("shift-tab").unwrap()));
        assert!(!is_shift_tab(&Keystroke::parse("tab").unwrap()) && !is_shift_tab(&Keystroke::parse("cmd-shift-tab").unwrap()));
    }

    /// t-gl6xmkls: a Reply that starts with `!` is a shell command, as in Claude Code's bash mode.
    #[test]
    fn a_reply_that_starts_with_a_bang_is_a_shell_command() {
        assert_eq!(shell_command("!git status"), Some("git status"));
        assert_eq!(shell_command("  ! ls -la \n"), Some("ls -la"));
        assert_eq!(shell_command("!"), None, "a bang alone is a message");
        assert_eq!(shell_command("hi !there"), None);
        let session = json!({"path": "/home/demo/code/api", "machine": "box"});
        assert_eq!(shell_hint_words(&session), "Shell command: runs in api on box. The agent sees it with your next message.");
    }

    /// A person's `!` row stands alone with its command as the title; the agent's tool calls around it keep their run.
    #[test]
    fn a_persons_shell_row_is_its_own_row_titled_with_the_command() {
        let bang = json!({"id": "shell-1", "kind": "tool", "tool": {"name": "!", "kind": "shell", "status": "done", "input": {"command": "git status"}}});
        let bash = json!({"id": "b1", "kind": "tool", "tool": {"name": "Bash", "kind": "shell", "status": "done", "input": {"command": "ls"}}});
        assert_eq!(tool_header(&bang["tool"]).1, "! git status");
        let items = [bash.clone(), bang, bash];
        assert_eq!((run_bounds(&items, 0), run_bounds(&items, 1), run_bounds(&items, 2)), (0..1, 1..2, 2..3));
    }

    #[test]
    fn esc_interrupts_only_a_working_agent_in_the_conversation_view() {
        let esc = Keystroke::parse("escape").unwrap();
        assert!(interrupts_on(&esc, &json!({"view": "conversation", "status": "working"}), &[]));
        assert!(interrupts_on(&esc, &json!({"view": "conversation", "status": "blocked"}), &[]));
        assert!(!interrupts_on(&esc, &json!({"view": "conversation", "status": "idle"}), &[]));
        assert!(!interrupts_on(&esc, &json!({"view": "terminal", "status": "working"}), &[]));
        assert!(!interrupts_on(&Keystroke::parse("cmd-escape").unwrap(), &json!({"view": "conversation", "status": "working"}), &[]));
        assert!(!interrupts_on(&Keystroke::parse("enter").unwrap(), &json!({"view": "conversation", "status": "working"}), &[]));
        let running = [json!({"id": "shell-1", "kind": "tool", "tool": {"name": "!", "kind": "shell", "status": "running", "input": {"command": "sleep 9"}}})];
        assert!(interrupts_on(&esc, &json!({"view": "conversation", "status": "idle"}), &running), "Esc stops a running ! command while the agent rests");
    }

    #[test]
    fn a_file_path_reads_relative_to_the_checkout() {
        assert_eq!(super::short_path("/w/api/src/login.ts", Some("/w/api")), "src/login.ts");
        assert_eq!(super::short_path("/w/api/src/login.ts", Some("/w/api/")), "src/login.ts");
        assert_eq!(super::short_path("/Users/x/Library/Docs/notes/SKILL.md", Some("/w/api")), "\u{2026}/notes/SKILL.md");
        assert_eq!(super::short_path("a/b.rs", None), "a/b.rs");
    }

    #[test]
    fn subagents_join_their_run_and_the_line_waits_on_them() {
        let task = |id: &str, status: &str| json!({"id": id, "kind": "tool", "tool": {"name": "Task", "input": {"description": "Find the limiter"}, "status": status}});
        let child = json!({"id": "g1", "kind": "assistant", "parent": "t1", "text": "found it"});
        let items = [json!({"id": "a", "kind": "assistant"}), task("t1", "running"), child.clone(), task("t2", "running"), json!({"id": "b", "kind": "assistant"})];
        assert_eq!(run_bounds(&items, 2), 1..4, "a subagent's text stays inside the run");
        assert_eq!(summarize_run(&items[1..4]).text, "Waiting on 2 subagents");
        let done = [task("t1", "ok"), child];
        assert_eq!(run_overview(&done, 0), "1 subagent");
        assert_eq!(
            tool_header(&json!({"name": "Task", "input": {"description": "Find the limiter", "subagent_type": "Explore"}})),
            (ToolKind::Agent, "Subagent  Find the limiter".into(), "Explore".into())
        );
    }

    #[test]
    fn a_call_with_several_subagents_counts_and_names_each() {
        let call = |status: &str, children: &[(&str, &str)]| {
            let children: Vec<Value> = children
                .iter()
                .map(|(title, status)| json!({"id": title, "title": title, "kind": "scout", "status": status, "error": if *status == "failed" { json!("rate limited") } else { Value::Null }}))
                .collect();
            json!({"id": "c", "kind": "tool", "tool": {"name": "subagent", "kind": "agent", "input": {}, "status": status, "subagents": children}})
        };
        let live = call("running", &[("Find it", "running"), ("Map it", "queued"), ("Test it", "done")]);
        assert_eq!(summarize_run(std::slice::from_ref(&live)).text, "Waiting on 2 subagents");
        assert_eq!(tool_header(&live["tool"]), (ToolKind::Agent, "3 subagents  Find it, Map it, Test it".into(), String::new()));
        assert_eq!(run_overview(&[live], 0), "3 subagents");
        let between = call("running", &[("Find it", "done")]);
        assert_eq!(summarize_run(&[between.clone()]).text, "1 subagent", "the call goes on and waits on none");
        let left = call("done", &[("Find it", "running"), ("Map it", "queued"), ("Test it", "done")]);
        assert_eq!(summarize_run(std::slice::from_ref(&left)), RunLine { live: false, failed: 0, text: "1 subagent \u{b7} 2 subagents in the background".into() });
        assert_eq!(summarize_run(&[call("done", &[("Find it", "running")])]).text, "Worked \u{b7} 1 subagent in the background", "it does not count twice");
        let shell = json!({"id": "s", "kind": "tool", "tool": {"name": "Bash", "kind": "shell", "status": "done", "input": {"command": "serve"}, "background": {"id": "s", "status": "running"}}});
        assert_eq!(summarize_run(&[left, shell]).text, "Ran 1 command \u{b7} 1 subagent \u{b7} 2 subagents, 1 shell in the background");
        assert_eq!(tool_header(&between["tool"]), (ToolKind::Agent, "Subagent  Find it".into(), "scout".into()));
        assert_eq!(tool_header(&call("done", &[("Find it", "failed")])["tool"]).2, "rate limited");
        assert_eq!(tool_header(&call("done", &[("Find it", "failed"), ("Map it", "done")])["tool"]).2, "1 failed");
        assert_eq!(tool_header(&json!({"name": "subagent", "kind": "agent", "input": {}})).1, "Subagent", "a guest's copy has no children");
    }

    #[test]
    fn a_persons_message_has_the_same_space_above_and_below() {
        let reply_actions = super::REPLY_ACTIONS + super::space::TIGHT;
        assert_eq!(gap_before(Some("assistant"), "user", false) + reply_actions, gap_before(Some("user"), "assistant", false), "the reply's action row is part of the room under it");
        assert_eq!(gap_before(Some("user"), "tool", false), super::space::TURN, "a run right after the message keeps the turn gap");
        assert_eq!(gap_before(Some("assistant"), "tool", false), super::space::TIGHT, "the action row already gives more than a block's room");
        assert_eq!(gap_before(Some("tool"), "tool", true), super::space::TIGHT);
        assert_eq!(gap_before(None, "user", false), super::space::TOP);
    }

    #[test]
    fn a_plan_card_reads_exit_plan_mode_and_each_button_answers_its_way() {
        let tool = json!({"name": "ExitPlanMode", "input": {"plan": "1. Add the table"}});
        assert_eq!(plan_of(&tool), Some("1. Add the table"));
        assert_eq!(plan_of(&json!({"name": "Write", "input": {"plan": "x"}})), None);
        assert_eq!(plan_answer("r1", PlanAnswer::Approve, ""), json!({"request": "r1", "allow": true}));
        assert_eq!(plan_answer("r1", PlanAnswer::AcceptEdits, ""), json!({"request": "r1", "allow": true, "mode": "acceptEdits"}));
        assert_eq!(plan_answer("r1", PlanAnswer::KeepPlanning, "split step 1")["message"], "The person wants to keep planning: split step 1");
        assert_eq!(plan_answer("r1", PlanAnswer::KeepPlanning, "")["allow"], false);
    }

    #[test]
    fn end_and_cmd_down_jump_to_the_latest() {
        let jumps = |k: &'static str| jumps_on(&Keystroke::parse(k).unwrap());
        assert!(jumps("end") && jumps("ctrl-end") && jumps("cmd-down"));
        assert!(!jumps("down") && !jumps("shift-end") && !jumps("cmd-shift-down") && !jumps("home"));
    }

    #[test]
    fn the_bubble_drops_image_placeholders_and_folds_pastes() {
        assert_eq!(bubble_segments("[Image #2] does this render right?"), [Segment::Text("does this render right?".into())]);
        assert_eq!(bubble_segments("[Image #1]"), [], "a message of only an image has no bubble");
        assert_eq!(bubble_segments("keep [Image #x] and [Image #] as typed"), [Segment::Text("keep [Image #x] and [Image #] as typed".into())]);
        assert_eq!(
            bubble_segments("Fix this:\n<pasted_content id=\"5c6f\">\nline one\nline two\n</pasted_content>\nthanks"),
            [Segment::Text("Fix this:".into()), Segment::Pasted("line one\nline two".into()), Segment::Text("thanks".into())]
        );
        assert_eq!(bubble_segments("<pasted_content id=\"1\">open"), [Segment::Text("<pasted_content id=\"1\">open".into())], "an unclosed tag stays text");
    }

    #[test]
    fn a_tool_row_names_what_the_tool_was_given() {
        assert_eq!(tool_summary(&json!({"command": "cargo test\n--all", "description": "run tests"})), "cargo test");
        assert_eq!(tool_summary(&json!({"file_path": "/w/a.rs", "content": "x"})), "/w/a.rs");
        assert_eq!(tool_summary(&json!({"pattern": "fn main"})), "fn main");
        assert_eq!(tool_summary(&json!({"other": 1})), "");
    }

    fn items(kinds: &[&str]) -> Vec<serde_json::Value> {
        kinds.iter().enumerate().map(|(n, kind)| json!({"id": format!("i{n}"), "kind": kind})).collect()
    }

    fn tool(name: &str, input: serde_json::Value, status: &str) -> serde_json::Value {
        json!({"id": "t", "kind": "tool", "tool": {"name": name, "input": input, "status": status}})
    }

    /// A script's run: `c` called two tools, one of them a script of its own, and one that started a subagent.
    fn nested_run() -> Vec<serde_json::Value> {
        let call = |id: &str, name: &str, caller: serde_json::Value| json!({"id": id, "kind": "tool", "tool": {"name": name, "input": {}, "status": "done", "nested_in": caller}});
        let mut agent = call("c/3", "ask_helpers", json!("c"));
        agent["tool"]["kind"] = json!("agent");
        agent["tool"]["subagents"] = json!([{"id": "a", "title": "Find it", "status": "done"}]);
        vec![call("c", "codemode", json!(null)), call("c/1", "read", json!("c")), call("c/2", "codemode", json!("c")), call("c/2/1", "read", json!("c/2")), agent, call("d", "bash", json!(null))]
    }

    #[test]
    fn a_nested_call_shows_under_its_open_caller_and_one_with_subagents_always() {
        let run = nested_run();
        let depths = |open: &[&str]| (0..run.len()).map(|at| depth_in_run(&run, at, |id| open.contains(&id))).collect::<Vec<_>>();
        assert_eq!(depths(&[]), [Some(0), None, None, None, Some(0), Some(0)]);
        assert_eq!(depths(&["c"]), [Some(0), Some(1), Some(1), None, Some(1), Some(0)]);
        assert_eq!(depths(&["c", "c/2"]), [Some(0), Some(1), Some(1), Some(2), Some(1), Some(0)]);
        assert_eq!(depths(&["c/2"])[3], None, "the caller itself is out of sight");
        assert_eq!(depth_in_run(&run[1..], 0, |_| false), Some(0), "nothing here can open its caller");
        assert_eq!(run_overview(&run, 0), "Explored 2 files \u{b7} ran 1 command \u{b7} 1 subagent", "each one counts in the run's line");
        assert_eq!(super::session_info::lineage(&run, false).len(), 1, "and its subagent in the chip");
    }

    /// A row that is folded away takes no room, or a script with a hundred calls would leave a hole under it.
    #[gpui::test]
    fn the_calls_of_a_closed_call_take_no_room(cx: &mut gpui::TestAppContext) {
        use crate::daemon;
        use gpui::AppContext as _;
        cx.update(gpui_base::init);
        let session = "s-nested-test";
        let mut items = vec![nested_run().remove(0)];
        items.extend((0..1000).map(|n| json!({"id": format!("c/{n}"), "kind": "tool", "tool": {"name": "read", "input": {"path": "a.rs"}, "status": "done", "nested_in": "c"}})));
        daemon::set_conversation(session, "pi", json!({"view": "conversation", "agent": "pi", "status": "idle", "items": items}));
        let (pane, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| super::ConversationView::from_props(&json!({"session": session, "agent": "pi"}), window, cx));
            Pane(view)
        });
        redraw(cx);
        let view = pane.read_with(cx, |p, _| p.0.clone());
        let past_the_pane = |cx: &mut gpui::VisualTestContext| {
            redraw(cx);
            view.read_with(cx, |v, _| f32::from(v.list.max_offset_for_scrollbar().y))
        };
        view.update(cx, |v, cx| v.toggle_run("c", cx));
        assert_eq!(past_the_pane(cx), 0.0, "the script's own row fits");
        view.update(cx, |v, cx| v.toggle("c", "c", cx));
        assert!(past_the_pane(cx) > 1000.0, "its calls show once it is open");
    }

    #[test]
    fn a_run_is_the_consecutive_tool_and_thinking_items() {
        let list = items(&["user", "thinking", "tool", "tool", "assistant", "tool", "user"]);
        assert_eq!(run_bounds(&list, 1), 1..4);
        assert_eq!(run_bounds(&list, 3), 1..4);
        assert_eq!(run_bounds(&list, 5), 5..6);
        assert_eq!(run_bounds(&list, 0), 0..1);
        assert_eq!(run_bounds(&list, 4), 4..5);
    }

    /// t-tvvcx0ek: a model that hides its reasoning sends thoughts with no words.
    #[gpui::test]
    fn a_finished_thought_with_no_words_draws_no_row_and_a_run_of_only_those_does_not_open(cx: &mut gpui::TestAppContext) {
        use crate::daemon;
        use gpui::AppContext as _;
        cx.update(gpui_base::init);
        let session = "s-wordless-test";
        let thought = |id: &str, more: serde_json::Value| {
            let mut item = json!({"id": id, "kind": "thinking", "text": "", "started_at": 1_000, "ended_at": 5_000});
            item.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            item
        };
        let call = json!({"id": "call", "kind": "tool", "tool": {"name": "bash", "status": "done", "input": {"command": "ls"}}, "started_at": 5_000, "ended_at": 6_000});
        let show = |streams: bool| {
            let first = if streams { thought("t1", json!({"streaming": true, "ended_at": null})) } else { thought("t1", json!({})) };
            let user = json!({"id": "u1", "kind": "user", "text": "Look"});
            let items = json!([user, first, call, {"id": "a1", "kind": "assistant", "text": "Then"}, thought("t2", json!({})), {"id": "a2", "kind": "assistant", "text": ""}]);
            daemon::set_conversation(session, "pi", json!({"view": "conversation", "agent": "pi", "status": "idle", "items": items}));
        };
        show(true);
        let (pane, cx) = cx.add_window_view(|window, cx| Pane(cx.new(|cx| super::ConversationView::from_props(&json!({"session": session, "agent": "pi"}), window, cx))));
        let view = pane.read_with(cx, |p, _| p.0.clone());
        redraw(cx);
        view.update(cx, |v, cx| v.toggle_run("t1", cx));
        view.update(cx, |v, cx| v.toggle_run("t2", cx));
        redraw(cx);
        assert!(cx.debug_bounds("conversation-thought-t1").is_some(), "it shows while the agent thinks");

        show(false);
        view.update(cx, |v, cx| {
            v.list.remeasure();
            cx.notify();
        });
        redraw(cx);
        assert!(cx.debug_bounds("conversation-run-fold-t1").is_some(), "the run keeps its line, although its first row draws nothing");
        assert!(cx.debug_bounds("conversation-thought-t1").is_none() && cx.debug_bounds("conversation-thought-t2").is_none());
        assert!(cx.debug_bounds("conversation-answer-a1").is_some() && cx.debug_bounds("conversation-answer-a2").is_none(), "nor does a reply with no words");
        for (run, opens) in [("t1", true), ("t2", false)] {
            let line = cx.debug_bounds(if opens { "conversation-run-fold-t1" } else { "conversation-run-fold-t2" }).unwrap();
            let is_open = |v: &super::ConversationView, _: &gpui::App| v.open.contains(&super::run_key(run));
            let before = view.read_with(cx, is_open);
            cx.simulate_click(line.center(), gpui::Modifiers::default());
            redraw(cx);
            assert_eq!(view.read_with(cx, is_open) != before, opens, "a click on {run}");
        }
        let line = daemon::with_conversation(session, "pi", |c| summarize_run(&c.unwrap().items[1..3]));
        assert_eq!(line, RunLine { live: false, failed: 0, text: "Ran 1 command \u{b7} 5s".into() });
    }

    #[test]
    fn the_run_line_says_worked_thought_or_what_it_did_so_far() {
        let mut done = vec![tool("Bash", json!({}), "ok"), tool("Read", json!({}), "ok")];
        done[0]["started_at"] = json!(1_000);
        done[1]["ended_at"] = json!(21_000);
        assert_eq!(summarize_run(&done), RunLine { live: false, failed: 0, text: "Explored 1 file \u{b7} ran 1 command \u{b7} 20s".into() });
        assert_eq!(summarize_run(&[tool("Bash", json!({}), "ok")]).text, run_overview(&[tool("Bash", json!({}), "ok")], 0));
        let mut thought = items(&["thinking"]);
        assert_eq!(summarize_run(&thought).text, "Thought");
        thought[0]["started_at"] = json!(0);
        thought[0]["ended_at"] = json!(4_200);
        assert_eq!(summarize_run(&thought).text, "Thought 4s");

        let live = |name: &str, input| summarize_run(&[tool(name, input, "running")]);
        assert_eq!(live("Bash", json!({"command": "bun test"})), RunLine { live: true, failed: 0, text: "Ran 1 command".into() }, "the status line, not the run line, names the step");
        assert_eq!(live("mcp__x__y", json!({})).text, "Working");
        let mut streaming = items(&["thinking"]);
        streaming[0]["streaming"] = json!(true);
        assert_eq!(summarize_run(&streaming).text, "Working");
        assert_eq!(summarize_run(&[tool("Bash", json!({}), "failed"), tool("Bash", json!({}), "ok"), tool("Bash", json!({}), "failed")]).failed, 2);
    }

    /// t-dujzhc1h: after the agent's process died inside a call, the daemon ends the call as lost and the turn as
    /// stopped. Nothing spins, and the composer still sends: the next message starts the agent again.
    #[test]
    fn a_call_cut_off_by_the_agents_end_stops_spinning_and_the_composer_still_sends() {
        let cut = [tool("Bash", json!({"command": "ls"}), "done"), tool("Bash", json!({"command": "cargo test"}), "lost")];
        assert!(!summarize_run(&cut).live, "a lost call is over");
        assert!(writable(&json!({"view": "conversation", "agent": "claude", "status": "stopped"})));
    }

    #[test]
    fn a_tool_header_names_what_the_call_did() {
        let header = |name: &str, input| tool_header(&json!({"name": name, "input": input}));
        assert_eq!(header("Bash", json!({"command": "bun test\nx", "description": "Run the tests"})), (ToolKind::Shell, "Run the tests".into(), "bun test".into()));
        assert_eq!(header("commandExecution", json!({"command": "ls -la\nx"})), (ToolKind::Shell, "ls -la".into(), String::new()));
        assert_eq!(header("Read", json!({"file_path": "a.ts", "offset": 10, "limit": 32})), (ToolKind::Read, "Read  a.ts".into(), "L10-42".into()));
        assert_eq!(header("Write", json!({"file_path": "a.ts"})).1, "Write  a.ts");
        assert_eq!(header("Edit", json!({"file_path": "a.ts", "old_string": "x", "new_string": "y\nz"})), (ToolKind::Edit, "Edit  a.ts".into(), "+2 -1".into()));
        assert_eq!(header("Grep", json!({"pattern": "rate", "path": "src"})).1, "Grep  rate in src");
        assert_eq!(header("Grep", json!({"pattern": "rate"})).1, "Grep  rate in .");
        assert_eq!(header("Glob", json!({"pattern": "*.rs"})).1, "Glob  *.rs");
        assert_eq!(header("find", json!({"pattern": "*.rs"})), (ToolKind::Glob, "Glob  *.rs".into(), String::new()), "pi's");
        assert_eq!((header("ls", json!({"path": "src"})).1, header("ls", json!({})).1), ("List  src".into(), "List  .".into()));
        assert_eq!(header("LS", json!({"path": "src"})).1, "List  src", "claude's own");
        assert_eq!(header("WebFetch", json!({"url": "https://x.dev"})).1, "WebFetch  https://x.dev");
        assert_eq!(header("TodoWrite", json!({})).1, "Todos");
        assert_eq!(header("mcp__db__query", json!({"query": "select 1"})), (ToolKind::Other, "db: query".into(), "select 1".into()));
        assert_eq!(header("Skill", json!({"skill": "review", "args": "PR 12\nmore"})), (ToolKind::Skill, "Skill  review".into(), "PR 12".into()));
    }

    #[test]
    fn only_a_command_that_is_the_title_reads_as_code() {
        let by_command = |name: &str, input| is_titled_by_command(&json!({"name": name, "input": input}));
        assert!(by_command("Bash", json!({"command": "bun test"})));
        assert!(by_command("Bash", json!({"command": "bun test", "description": "  "})));
        assert!(by_command("commandExecution", json!({"command": "bun test"})), "codex");
        assert!(is_titled_by_command(&json!({"name": "!", "kind": "shell", "input": {"command": "git status"}})), "a command the person ran");
        assert!(!by_command("Bash", json!({"command": "bun test", "description": "Run the tests"})));
        assert!(!by_command("Read", json!({"file_path": "a.ts"})));
    }

    #[test]
    fn the_daemons_tool_kind_wins_over_the_tool_name() {
        let call = json!({"name": "run_tests", "kind": "shell", "input": {"command": "bun test"}});
        assert_eq!(tool_header(&call), (ToolKind::Shell, "bun test".into(), String::new()));
        assert_eq!(tool_header(&json!({"name": "Bash", "kind": "read", "input": {"path": "a.ts"}})).0, ToolKind::Read);
        assert_eq!(tool_header(&json!({"name": "Bash", "kind": "telepathy", "input": {}})).0, ToolKind::Shell, "a kind this app does not know falls back to the name");
        assert_eq!(run_overview(&[json!({"id": "x", "kind": "tool", "tool": {"name": "run_tests", "kind": "shell", "input": {}, "status": "ok"}})], 0), "Ran 1 command");
    }

    #[test]
    fn a_skill_call_opens_to_its_markdown_only_once_the_agent_loaded_it() {
        assert!(!skill_loaded("Launching skill: review"), "claude's first answer is not the skill");
        assert!(!skill_loaded(""));
        assert!(skill_loaded("Base directory for this skill: /s/review\n\n# Review"));
        assert_eq!(skill_text("Base directory for this skill: /s/review\n\n# Review"), "# Review", "the folder line is for the model");
        assert_eq!(skill_text("# Wrap\n\nShip it."), "# Wrap\n\nShip it.");
    }

    #[test]
    fn edits_count_added_and_removed_lines() {
        assert_eq!(edit_counts(&edit_files(&json!({"old_string": "a\nb", "new_string": "c"}))), (1, 2));
        assert_eq!(edit_counts(&edit_files(&json!({"edits": [{"old_string": "a", "new_string": "b\nc"}, {"old_string": "", "new_string": "d"}]}))), (3, 1));
        assert_eq!(edit_counts(&edit_files(&json!({"file_path": "x"}))), (0, 0));
        assert_eq!(edit_counts(&edit_files(&json!({"path": "a.ts", "oldText": "a", "newText": "b"}))), (1, 1), "pi's edit");
        let codex = edit_files(&json!({"files": [{"path": "a.rs", "kind": "update", "diff": "@@ -1 +1 @@\n-a\n+b\n"}, {"path": "n.txt", "kind": "add", "diff": "x\ny\n"}]}));
        assert_eq!(codex.iter().map(|(p, _)| p.as_str()).collect::<Vec<_>>(), ["a.rs", "n.txt"]);
        assert_eq!(edit_counts(&codex), (3, 1));
    }

    #[test]
    fn an_opened_run_is_summarised_in_one_sentence() {
        let list = vec![
            tool("Read", json!({"file_path": "a.ts"}), "ok"),
            tool("Read", json!({"file_path": "b.ts"}), "ok"),
            tool("Grep", json!({"pattern": "x"}), "ok"),
            tool("Edit", json!({"file_path": "src/login.ts"}), "ok"),
            tool("Bash", json!({"command": "bun test"}), "ok"),
        ];
        assert_eq!(run_overview(&list, 0), "Explored 2 files, 1 search \u{b7} edited login.ts \u{b7} ran 1 command");
        assert_eq!(run_overview(&items(&["thinking"]), 0), "");
    }

    #[test]
    fn a_leading_cd_is_shortened_to_its_last_folder() {
        assert_eq!(shorten_cd("cd /Users/x/code/ktrlr && cargo test"), "cd \u{2026}/ktrlr && cargo test");
        assert_eq!(shorten_cd("cd \"/a/b c/\" && ls"), "cd \u{2026}/b c && ls");
        assert_eq!(shorten_cd("cd src && ls"), "cd src && ls");
        assert_eq!(shorten_cd("cargo test"), "cargo test");
    }

    #[test]
    fn markdown_becomes_plain_text() {
        let markdown = "## Title\n\n**Bold** and *soft* and `code` with [a link](http://x.dev) in snake_case_name.\n\n* one\n  - two\n\n```rust\nlet _x = *y;\n```";
        assert_eq!(markdown_to_plain(markdown), "Title\n\nBold and soft and code with a link in snake_case_name.\n\n- one\n  - two\n\nlet _x = *y;");
    }

    struct Feed {
        list: gpui::ListState,
    }

    impl gpui::Render for Feed {
        fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl gpui::IntoElement {
            use gpui::{IntoElement as _, ParentElement as _, Styled as _, div, list, px};
            div().relative().size_full().child(list(self.list.clone(), |_, _, _| div().h(px(40.0)).into_any_element()).size_full()).child(feed_scrollbar(&self.list))
        }
    }

    fn feed(cx: &mut gpui::TestAppContext) -> (gpui::Entity<Feed>, &mut gpui::VisualTestContext) {
        use gpui::{ListAlignment, ListState, px};
        cx.update(gpui_base::init);
        let (feed, cx) = cx.add_window_view(|_, _| Feed { list: ListState::new(200, ListAlignment::Top, px(1000.0)) });
        cx.run_until_parked();
        (feed, cx)
    }

    fn scrolled(feed: &gpui::Entity<Feed>, cx: &mut gpui::VisualTestContext) -> gpui::Pixels {
        feed.read_with(cx, |f, _| -f.list.scroll_px_offset_for_scrollbar().y)
    }

    fn drag_down_the_right_edge(feed: &gpui::Entity<Feed>, cx: &mut gpui::VisualTestContext, inset: gpui::Pixels) {
        // Well inside the thumb, which starts a few px below the top.
        drag_from(feed, cx, inset, gpui::px(40.0));
    }

    fn drag_from(feed: &gpui::Entity<Feed>, cx: &mut gpui::VisualTestContext, inset: gpui::Pixels, down: gpui::Pixels) {
        use gpui::{Modifiers, MouseButton, point, px};
        let bounds = feed.read_with(cx, |f, _| f.list.viewport_bounds());
        let top = point(bounds.right() - inset, bounds.top() + down);
        let lower = point(top.x, top.y + px(200.0));
        cx.simulate_mouse_move(top, None, Modifiers::default());
        cx.simulate_mouse_down(top, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_move(lower, Some(MouseButton::Left), Modifiers::default());
        cx.simulate_mouse_up(lower, MouseButton::Left, Modifiers::default());
        cx.run_until_parked();
    }

    #[test]
    fn a_bubble_is_as_wide_as_its_widest_line_with_room_for_marks_and_code() {
        // Every character 10 px wide, code's 8.
        let measure = |line: &str, mono: bool| line.chars().count() as f32 * if mono { 8.0 } else { 10.0 };
        let slack = 7.0;
        assert_eq!(words_width("ship it", 14.0, measure), 70.0 + slack, "a short message keeps a short bubble");
        assert_eq!(words_width("a\nlonger line", 14.0, measure), 110.0 + slack, "the widest typed line sets it");
        assert_eq!(words_width("- item", 14.0, measure), 60.0 + 14.0 + slack, "a list item leaves room for its indent");
        assert_eq!(words_width("```sh\nabcdefghijklmnopqrst\n```", 14.0, measure), 20.0 * 8.0 + 30.0 + slack, "code lines measure in mono inside the block's sides");
        assert_eq!(words_width("```\nx\n```", 14.0, measure), 120.0 + slack, "a block's header keeps room for Wrap and Copy");
    }

    struct Words(String);

    impl gpui::Render for Words {
        fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl gpui::IntoElement {
            use gpui::{ParentElement as _, Styled as _};
            gpui::div().w(gpui::px(480.0)).child(super::user_words("conversation-user-test-1".into(), self.0.clone()))
        }
    }

    struct SkillCard(&'static str, &'static str);

    impl gpui::Render for SkillCard {
        fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl gpui::IntoElement {
            use gpui::{ParentElement as _, Styled as _};
            gpui::div().size_full().child(super::skill_markdown("skill-1", self.0, Some(self.1.to_owned())))
        }
    }

    #[gpui::test]
    fn a_link_in_a_skill_card_belongs_to_the_sessions_machine(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_base::init);
        let mut opened = |source: &'static str, machine: &'static str| {
            let (_, cx) = cx.add_window_view(|_, _| SkillCard(source, machine));
            for _ in 0..3 {
                cx.run_until_parked();
                cx.update(|window, cx| window.draw(cx).clear(cx));
            }
            cx.simulate_click(gpui::point(gpui::px(40.0), gpui::px(24.0)), gpui::Modifiers::none());
            cx.run_until_parked();
            cx.opened_url()
        };
        assert_eq!(opened("[the preview that it starts](http://127.1:3000/x)", "joined:local"), None);
        assert_eq!(opened("[the preview that it starts](https://example.com/x)", "joined:local").as_deref(), Some("https://example.com/x"));
    }

    #[gpui::test]
    fn the_persons_words_render_as_markdown_with_code_headers(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_base::init);
        let source = "Two things:\n\n- run `ls`\n- then this:\n\n```sh\necho hi\n```\n";
        let (_, cx) = cx.add_window_view(|_, _| Words(source.into()));
        for _ in 0..3 {
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
        }
        let copy = ["echo hi", "echo hi\n"].iter().any(|code| {
            use std::hash::{Hash, Hasher};
            let mut hash = std::collections::hash_map::DefaultHasher::new();
            code.hash(&mut hash);
            cx.debug_bounds(format!("copy-{:x}", hash.finish()).leak()).is_some()
        });
        assert!(copy, "a fenced block in the person's message gets the reply's code header");
    }

    struct Controls;

    impl gpui::Render for Controls {
        fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl gpui::IntoElement {
            use gpui::{InteractiveElement as _, IntoElement as _, ParentElement as _, Styled as _, div, px};
            let control = |name: &'static str| div().debug_selector(move || name.into()).w(px(40.0)).h(px(20.0)).into_any_element();
            let send = div().debug_selector(|| "send".into()).size(px(super::SEND)).into_any_element();
            div().w(px(480.0)).child(super::control_row(control("attach"), Some(control("model")), send))
        }
    }

    #[gpui::test]
    fn the_composers_controls_sit_on_the_send_buttons_bottom_edge(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_base::init);
        let (_, cx) = cx.add_window_view(|_, _| Controls);
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let send = cx.debug_bounds("send").expect("send drawn");
        for name in ["attach", "model"] {
            let control = cx.debug_bounds(name).expect("control drawn");
            assert_eq!(control.bottom(), send.bottom(), "{name} shares the send button's bottom edge");
            assert!(control.top() > send.top(), "{name} is shorter than the send button");
        }
    }

    struct Badges(std::rc::Rc<std::cell::RefCell<Vec<super::attach::Chip>>>);

    impl gpui::Render for Badges {
        fn render(&mut self, _: &mut gpui::Window, cx: &mut gpui::Context<Self>) -> impl gpui::IntoElement {
            use gpui::{ParentElement as _, Styled as _};
            let chips = self.0.borrow().clone();
            let badges = chips.iter().enumerate().map(|(ix, chip)| {
                let held = self.0.clone();
                super::file_badge(
                    ix,
                    chip,
                    None,
                    cx.listener(move |_, _, _, cx| {
                        held.borrow_mut().remove(ix);
                        cx.notify();
                    }),
                )
            });
            gpui::div().w(gpui::px(480.0)).flex().flex_wrap().children(badges)
        }
    }

    /// t-84ydou9k: an attachment is a small pill with its name cut in the middle, and its x removes it.
    #[gpui::test]
    fn an_attachment_is_a_small_pill_whose_x_removes_it(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_base::init);
        let mut files = super::attach::Chips::default();
        files.add(["/tmp/CleanShot 2026-12-08 at 19.01.23@2x.png", "/tmp/notes.md"].map(std::path::PathBuf::from));
        let held = std::rc::Rc::new(std::cell::RefCell::new(files.iter().cloned().collect::<Vec<_>>()));
        let (_, cx) = cx.add_window_view(|_, _| Badges(held.clone()));
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let first = cx.debug_bounds("conversation-file-0").expect("the first badge drawn");
        let second = cx.debug_bounds("conversation-file-1").expect("the second badge drawn");
        assert!(first.size.height <= gpui::px(super::FILE_CHIP_HEIGHT + 0.5), "a compact pill: {:?}", first.size);
        assert!(first.size.width < gpui::px(220.0), "the long name is cut, not the badge stretched: {:?}", first.size);
        assert!(second.size.width < first.size.width, "a short name makes a shorter badge");
        let x = cx.debug_bounds("conversation-file-remove-0").expect("the x keeps its place while hidden");
        assert!(first.contains(&x.center()), "the x sits inside its badge");
        cx.simulate_mouse_move(first.center(), None, gpui::Modifiers::default());
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert_eq!(cx.debug_bounds("conversation-file-0").map(|b| b.size), Some(first.size), "hovering never changes the badge's size");
        cx.simulate_click(x.center(), gpui::Modifiers::default());
        cx.run_until_parked();
        let left: Vec<String> = held.borrow().iter().map(|c| c.name.clone()).collect();
        assert_eq!(left, ["notes.md"]);
    }

    #[gpui::test]
    fn dragging_the_feeds_scroll_bar_scrolls_it(cx: &mut gpui::TestAppContext) {
        let (feed, cx) = feed(cx);
        drag_down_the_right_edge(&feed, cx, gpui::px(5.0));
        assert!(scrolled(&feed, cx) > gpui::px(100.0), "the thumb at the feed's right edge takes the drag");
    }

    pub(super) struct Pane(pub(super) gpui::Entity<super::ConversationView>);

    impl gpui::Render for Pane {
        fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl gpui::IntoElement {
            use gpui::{ParentElement as _, Styled as _};
            gpui::div().w(gpui::px(720.0)).h(gpui::px(600.0)).child(self.0.clone())
        }
    }

    thread_local! {
        pub(super) static FACTS_READ: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        pub(super) static STOPS_SENT: std::cell::RefCell<Vec<serde_json::Value>> = const { std::cell::RefCell::new(Vec::new()) };
    }

    #[gpui::test]
    fn a_draw_of_an_unchanged_chat_reads_no_item_it_does_not_show(cx: &mut gpui::TestAppContext) {
        use crate::daemon;
        use gpui::AppContext as _;
        cx.update(gpui_base::init);
        let session = "s-facts-test";
        let shell = |id: &str| json!({"id": id, "kind": "tool", "tool": {"name": "Bash", "status": "done", "input": {"command": "serve"}, "background": {"id": id, "status": "running"}}});
        let reply = |items: serde_json::Value| json!({"view": "conversation", "agent": "claude", "status": "idle", "items": items});
        daemon::set_conversation(session, "claude", reply(json!([{"id": "u1", "kind": "user", "text": "Serve it"}, shell("a")])));
        let (pane, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| super::ConversationView::from_props(&json!({"session": session, "agent": "claude"}), window, cx));
            Pane(view)
        });
        let view = pane.read_with(cx, |p, _| p.0.clone());
        redraw(cx);
        let shells = |cx: &mut gpui::VisualTestContext| view.update(cx, |view, cx| view.shells_act(Some(false), cx))["shells"].as_array().unwrap().len();
        assert_eq!(shells(cx), 1);

        let before = FACTS_READ.get();
        for _ in 0..3 {
            view.update(cx, |_, cx| cx.notify());
            redraw(cx);
        }
        assert_eq!(FACTS_READ.get(), before);

        daemon::set_conversation(session, "claude", reply(json!([{"id": "u1", "kind": "user", "text": "Serve it"}, shell("a"), shell("b")])));
        view.update(cx, |_, cx| cx.notify());
        redraw(cx);
        assert_eq!(FACTS_READ.get(), before + 1, "a change is read once");
        assert_eq!(shells(cx), 2);
        view.update(cx, |view, _| view.shells.dismissed.insert("a".into()));
        assert_eq!(shells(cx), 1, "a dismissed shell leaves the list");
    }

    /// Background work runs only at `run_until_parked`: before it, the image is neither converted nor written.
    #[gpui::test]
    fn a_pasted_image_shows_its_chip_at_once_and_is_written_in_the_background(cx: &mut gpui::TestAppContext) {
        use gpui::{AppContext as _, ClipboardItem, Image, ImageFormat};
        cx.update(gpui_base::init);
        let session = "s-paste-test";
        crate::daemon::set_conversation(session, "claude", json!({"view": "conversation", "agent": "claude", "status": "idle", "items": []}));
        let slot = std::rc::Rc::new(std::cell::RefCell::new(None));
        let made = slot.clone();
        let (_, cx) = cx.add_window_view(move |window, cx| {
            let view = cx.new(|cx| super::ConversationView::from_props(&json!({"session": session, "agent": "claude"}), window, cx));
            *made.borrow_mut() = Some(view.clone());
            Pane(view)
        });
        let view = slot.borrow_mut().take().unwrap();
        cx.run_until_parked();
        let paste = |bytes: Vec<u8>, cx: &mut gpui::VisualTestContext| {
            cx.write_to_clipboard(ClipboardItem::new_image(&Image::from_bytes(ImageFormat::Bmp, bytes)));
            assert!(view.update(cx, |view, cx| view.paste_files(cx)));
            view.update(cx, |view, _| view.files.iter().last().unwrap().path.clone())
        };
        let mut bmp = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(2, 2).write_to(&mut bmp, image::ImageFormat::Bmp).unwrap();

        let path = paste(bmp.into_inner(), cx);
        assert!(!path.exists(), "nothing is written on this thread");
        let saving = view.update(cx, |view, _| view.saving[&path].clone());
        assert!(saving.try_recv().is_err_and(|e| e.is_empty()), "a message sent now waits for the file");
        cx.run_until_parked();
        assert!(std::fs::read(&path).unwrap().starts_with(b"\x89PNG"));
        assert!(saving.is_closed());

        // A message sent while an image is still being written waits for it, whatever else the app does meanwhile.
        let (writing, saved) = async_channel::bounded(1);
        let sent = std::path::PathBuf::from("/no-such-folder/still-written.png");
        view.update_in(cx, |view, window, cx| {
            view.saving.insert(sent.clone(), saved);
            view.send_with_files("Look".into(), Vec::new(), vec![sent.clone()], window, cx);
        });
        cx.run_until_parked();
        assert_eq!(view.update(cx, |view, _| view.error.clone()), None, "it did not look for the file yet");
        drop(writing);
        cx.run_until_parked();
        view.update_in(cx, |view, window, cx| {
            assert!(view.error.take().is_some() && view.files.holds(&sent), "then it sends, and a failure gives the files back");
            assert_eq!(view.composer.read(cx).value().to_string(), "Look");
            view.saving.remove(&sent);
            view.forget_file(&sent, cx);
            view.composer.update(cx, |s, cx| s.set_value("", window, cx));
        });
        view.update(cx, |view, _| assert!(view.saving.is_empty() && view.files.holds(&path) && view.error.is_none()));
        let _ = std::fs::remove_file(&path);

        let broken = paste(b"broken".to_vec(), cx);
        cx.run_until_parked();
        view.update(cx, |view, _| {
            assert!(!view.files.holds(&broken) && view.files.holds(&path), "only the one that could not be saved goes");
            assert_eq!(view.error.as_deref(), Some("The pasted image could not be saved: the image could not be read"));
        });
    }

    fn no_answer() -> super::RpcError {
        super::RpcError::new(super::ErrorKind::Unavailable, "the daemon did not answer in time; it may still do the work")
    }

    fn kept_as_row() -> super::RpcError {
        let mut e = super::RpcError::new(super::ErrorKind::Unavailable, "the agent is not reading");
        e.data.detail = Some(json!({"not_sent": "u9"}));
        e
    }

    fn not_sent_view<'a>(session: &str, cx: &'a mut gpui::TestAppContext) -> (gpui::Entity<super::ConversationView>, &'a mut gpui::VisualTestContext) {
        use crate::daemon;
        use gpui::AppContext as _;
        cx.update(gpui_base::init);
        let held = json!({"id": "u9", "kind": "user", "text": "Add limits", "not_sent": {"reason": "The agent stopped reading.", "text": "Add limits", "attachments": ["/srv/a.png"]}});
        daemon::set_conversation(session, "claude", json!({"view": "conversation", "agent": "claude", "status": "idle", "items": [held]}));
        let (pane, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| super::ConversationView::from_props(&json!({"session": session, "agent": "claude"}), window, cx));
            Pane(view)
        });
        let view = pane.read_with(cx, |p, _| p.0.clone());
        (view, cx)
    }

    #[gpui::test]
    fn a_message_the_agent_never_read_shows_why_with_send_again_and_dismiss(cx: &mut gpui::TestAppContext) {
        let (_view, cx) = not_sent_view("s-not-sent-row-test", cx);
        redraw(cx);
        let row = cx.debug_bounds("conversation-not-sent-u9").expect("the not-sent line under the message");
        let again = cx.debug_bounds("conversation-send-again-u9").expect("Send again");
        let dismiss = cx.debug_bounds("conversation-dismiss-u9").expect("Dismiss");
        assert!(row.contains(&again.origin) && row.contains(&dismiss.origin), "both buttons sit in the line");
    }

    #[gpui::test]
    fn a_failure_a_row_shows_is_not_said_again_above_the_composer(cx: &mut gpui::TestAppContext) {
        use crate::daemon;
        let (session, ended) = ("s-said-once-test", "The agent stopped reading messages, so Ktrlr ended it.");
        let (view, cx) = not_sent_view(session, cx);
        let mut shown_with = |error: &str, hint: serde_json::Value| {
            let held = json!({"id": "u9", "kind": "user", "text": "Add limits", "not_sent": {"reason": "r", "hint": hint, "text": "Add limits"}});
            daemon::set_conversation(session, "claude", json!({"view": "conversation", "agent": "claude", "status": "stopped", "error": error, "items": [held]}));
            view.update(cx, |_, cx| cx.notify());
            redraw(cx);
            cx.debug_bounds("conversation-error").is_some()
        };
        assert!(!shown_with(ended, json!(ended)), "the row says it");
        assert!(shown_with("pi: command not found", json!(ended)), "another error still shows");
        assert!(shown_with(ended, json!(null)), "a row with no hint does not hide it");
    }

    #[test]
    fn send_again_sends_the_text_and_files_in_place_of_the_row() {
        let held = json!({"reason": "r", "text": "Add limits", "attachments": ["/srv/a.png", "/srv/b.txt"]});
        let params = super::send_again_params("u9", &held);
        assert_eq!((params["text"].clone(), params["attachments"].clone(), params["replaces"].clone()), (json!("Add limits"), json!(["/srv/a.png", "/srv/b.txt"]), json!("u9")));
        assert!(super::send_again_params("u9", &json!({"reason": "r"})).get("attachments").is_none(), "no files, no list");
    }

    #[gpui::test]
    fn a_row_takes_one_click_at_a_time(cx: &mut gpui::TestAppContext) {
        let (view, cx) = not_sent_view("s-not-sent-once-test", cx);
        view.update(cx, |view, cx| {
            let held = json!({"reason": "r", "text": "Add limits"});
            view.send_again("u9", &held, cx);
            assert!(view.resolving.contains("u9"), "the first click is on its way");
            assert!(!view.begin_row_action("u9"), "a second click does nothing");
            view.dismiss_not_sent("u9", cx);
        });
    }

    #[gpui::test]
    fn a_failed_send_puts_the_words_back_unless_the_chat_has_them(cx: &mut gpui::TestAppContext) {
        let (view, cx) = not_sent_view("s-failed-send-test", cx);
        view.update_in(cx, |view, window, cx| {
            view.composer.update(cx, |s, cx| s.set_value("Add limits", window, cx));
            view.send(window, cx);
        });
        cx.run_until_parked();
        view.update_in(cx, |view, _, cx| {
            assert_eq!(view.composer.read(cx).value().to_string(), "Add limits", "a send that failed gives the words back");
            assert!(view.error.is_some());
        });
        let plain = super::RpcError::new(super::ErrorKind::Internal, "boom");
        assert!(super::words_are_lost(&plain, true) && super::failure_notice(&plain).as_deref() == Some("boom"));
        assert!(!super::words_are_lost(&kept_as_row(), false) && super::failure_notice(&kept_as_row()).is_none(), "the row has them and says why");
        assert!(!super::words_are_lost(&no_answer(), true), "the chat shows the message");
        assert!(super::words_are_lost(&no_answer(), false), "nothing else has the words");
        let mut far = super::RpcError::new(super::ErrorKind::Unavailable, "box did not answer in 15 s; the change may have applied");
        far.data.detail = Some(json!({"op_id": "k", "may_have_applied": true}));
        assert_eq!(super::failure_notice(&far).as_deref(), Some(super::NO_ANSWER_NOTICE));
        view.read_with(cx, |view, _| assert_eq!((view.times_shown("Add limits"), view.times_shown("Other")), (1, 0)));
    }

    #[gpui::test]
    fn a_missing_answer_is_said_in_plain_words_and_clears_on_the_next_event(cx: &mut gpui::TestAppContext) {
        use crate::daemon;
        let session = "s-no-answer-test";
        let (view, cx) = not_sent_view(session, cx);
        view.update(cx, |view, cx| view.take_reply(Err(no_answer()), cx));
        view.read_with(cx, |view, _| assert_eq!(view.error.as_deref(), Some(super::NO_ANSWER_NOTICE)));
        assert!(!super::NO_ANSWER_NOTICE.contains("daemon did not answer in time"));
        let event = |id: &str| {
            json!({"seq": 1, "machine": "local", "type": "conversation.item",
            "data": {"session": session, "machine": "local", "agent_name": "claude", "item": {"id": id, "kind": "assistant", "text": "Hi."}}})
        };
        daemon::apply_event_for_test(event("a1"));
        view.update(cx, |view, cx| view.follow_daemon(cx));
        view.read_with(cx, |view, _| assert_eq!(view.error, None, "an event for the chat clears it"));

        view.update(cx, |view, cx| view.take_reply(Err(super::RpcError::new(super::ErrorKind::Internal, "boom")), cx));
        daemon::apply_event_for_test(event("a2"));
        view.update(cx, |view, cx| view.follow_daemon(cx));
        view.read_with(cx, |view, _| assert_eq!(view.error.as_deref(), Some("boom"), "other errors stay"));
    }

    pub(super) fn redraw(cx: &mut gpui::VisualTestContext) {
        for _ in 0..3 {
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
        }
    }

    pub(super) fn call_with_children() -> serde_json::Value {
        json!({"id": "call", "kind": "tool", "tool": {"name": "subagent", "kind": "agent", "status": "running", "input": {}, "subagents": [
            {"id": "a", "title": "Find it", "status": "running", "model": "openai/gpt-x"},
            {"id": "b", "title": "Map it", "status": "running", "model": "anthropic/opus"},
        ]}})
    }

    #[test]
    fn the_subagents_list_names_a_model_only_where_it_is_not_the_conversations() {
        let details = |view: serde_json::Value| -> Vec<Option<String>> {
            let entries = menu_entries(ChipMenu::Subagents, &view, &[call_with_children()], &Default::default());
            entries.into_iter().filter_map(|e| if let crate::ui::MenuEntry::Item { detail, .. } = e { Some(detail.map(|d| d.to_string())) } else { None }).collect()
        };
        assert_eq!(details(json!({"status": "working", "model": "openai/gpt-x"})), [None, Some("opus".to_owned())]);
    }

    /// The Stop of a row and of the card ask the daemon and leave the list open and the card as it was. A faded one does nothing.
    #[gpui::test]
    fn a_stop_in_the_list_and_on_the_card_asks_the_daemon(cx: &mut gpui::TestAppContext) {
        use crate::daemon;
        use gpui::AppContext as _;
        cx.update(gpui_base::init);
        let session = "s-stop-child-test";
        let mut call = call_with_children();
        let set = |call: &serde_json::Value| {
            daemon::set_conversation(session, "pi", json!({"view": "conversation", "agent": "pi", "status": "working", "items": [{"id": "u1", "kind": "user", "text": "Look into it"}, call]}))
        };
        call["tool"]["subagents"][0]["can_stop"] = json!(true);
        call["tool"]["subagents"][1]["stop_note"] = json!("It runs inside pi.");
        set(&call);
        let (pane, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| super::ConversationView::from_props(&json!({"session": session, "agent": "pi"}), window, cx));
            Pane(view)
        });
        let view = pane.read_with(cx, |p, _| p.0.clone());
        let sent = || super::tests::STOPS_SENT.with_borrow_mut(std::mem::take);
        sent();
        view.update(cx, |view, cx| {
            view.open.insert(super::run_key("call"));
            view.chip_menu = Some(ChipMenu::Subagents);
            cx.notify();
        });
        redraw(cx);
        let can = cx.debug_bounds("menu-action-0").expect("the first subagent's Stop");
        let cannot = cx.debug_bounds("menu-action-1").expect("the second one's");
        cx.simulate_click(cannot.center(), gpui::Modifiers::default());
        assert!(sent().is_empty() && view.read_with(cx, |v, _| v.chip_menu.is_some()), "a faded Stop picks nothing");
        cx.simulate_click(can.center(), gpui::Modifiers::default());
        assert_eq!(sent(), [json!({"call": "call", "subagent": "a"})]);
        assert!(view.read_with(cx, |v, _| v.chip_menu.is_some()), "the list stays, so the row's change shows");

        view.update(cx, |view, cx| {
            view.chip_menu = None;
            cx.notify();
        });
        redraw(cx);
        let all = cx.debug_bounds("conversation-stop-all-call").expect("Stop all on the card");
        cx.simulate_click(all.center(), gpui::Modifiers::default());
        assert_eq!(sent(), [json!({"call": "call"})]);
        assert!(!view.read_with(cx, |v, _| v.open.contains("call")), "the click does not open the card");
        call["tool"]["subagents"][0]["can_stop"] = json!(false);
        set(&call);
        view.update(cx, |_, cx| cx.notify());
        redraw(cx);
        let all = cx.debug_bounds("conversation-stop-all-call").expect("it stays, faded");
        cx.simulate_click(all.center(), gpui::Modifiers::default());
        assert!(sent().is_empty());
    }

    /// A stopped row keeps its place while the list is open: a second click there must not stop another subagent.
    #[gpui::test]
    fn a_second_click_where_stop_was_stops_no_other_subagent(cx: &mut gpui::TestAppContext) {
        use crate::daemon;
        use gpui::AppContext as _;
        cx.update(gpui_base::init);
        let session = "s-stop-twice-test";
        let mut call = call_with_children();
        let third = call["tool"]["subagents"][0].clone();
        call["tool"]["subagents"].as_array_mut().unwrap().push(third);
        for (at, id) in ["a", "b", "c"].into_iter().enumerate() {
            call["tool"]["subagents"][at] = json!({"id": id, "title": id, "status": "running", "can_stop": true});
        }
        let set = |call: &serde_json::Value| {
            daemon::set_conversation(session, "pi", json!({"view": "conversation", "agent": "pi", "status": "working", "items": [{"id": "u1", "kind": "user", "text": "Look into it"}, call]}))
        };
        set(&call);
        let (pane, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| super::ConversationView::from_props(&json!({"session": session, "agent": "pi"}), window, cx));
            Pane(view)
        });
        let view = pane.read_with(cx, |p, _| p.0.clone());
        let sent = || super::tests::STOPS_SENT.with_borrow_mut(std::mem::take);
        for at in 0..3 {
            set(&call);
            view.update(cx, |view, cx| {
                view.chip_menu = None;
                view.toggle_menu(ChipMenu::Subagents, cx);
            });
            redraw(cx);
            sent();
            let place = cx.debug_bounds(["menu-action-0", "menu-action-1", "menu-action-2"][at]).expect("its Stop").center();
            cx.simulate_click(place, gpui::Modifiers::default());
            assert_eq!(sent().len(), 1);
            let mut ended = call.clone();
            ended["tool"]["subagents"][at]["status"] = json!("stopped");
            ended["tool"]["subagents"][at]["can_stop"] = json!(false);
            set(&ended);
            view.update(cx, |_, cx| cx.notify());
            redraw(cx);
            cx.simulate_click(place, gpui::Modifiers::default());
            assert!(sent().is_empty(), "row {at}");

            // The stop can wake the model, which starts another one: the newest call is the first in the list.
            let newer = json!({"id": "newer", "kind": "tool", "tool": {"name": "subagent", "kind": "agent", "status": "running", "input": {}, "subagents": [{"id": "n", "title": "n", "status": "running", "can_stop": true}]}});
            daemon::set_conversation(session, "pi", json!({"view": "conversation", "agent": "pi", "status": "working", "items": [{"id": "u1", "kind": "user", "text": "Look into it"}, ended, newer]}));
            view.update(cx, |view, cx| {
                view.chip_menu = Some(ChipMenu::Subagents);
                cx.notify();
            });
            redraw(cx);
            cx.simulate_click(place, gpui::Modifiers::default());
            assert!(sent().is_empty(), "row {at}, with a new subagent");
            view.update(cx, |view, cx| {
                view.chip_menu = None;
                view.toggle_menu(ChipMenu::Subagents, cx);
            });
            redraw(cx);
            assert!(cx.debug_bounds("menu-action-1").is_some(), "the list opens again with the new subagent and the two at work");
        }

        // Another row gets its second line, or loses it, while the list is open.
        for (before, after) in [(json!(null), json!("bash: ls")), (json!("bash: ls"), json!(null))] {
            call["tool"]["subagents"][1]["last"] = before;
            call["tool"]["subagents"][2]["last"] = json!("read: a.rs");
            set(&call);
            view.update(cx, |view, cx| {
                view.chip_menu = None;
                view.toggle_menu(ChipMenu::Subagents, cx);
            });
            redraw(cx);
            let places = || ["menu-action-0", "menu-action-1", "menu-action-2"];
            let stood = places().map(|name| cx.debug_bounds(name).expect("its Stop"));
            cx.simulate_click(stood[0].center(), gpui::Modifiers::default());
            call["tool"]["subagents"][1]["last"] = after;
            set(&call);
            view.update(cx, |_, cx| cx.notify());
            redraw(cx);
            assert_eq!(places().map(|name| cx.debug_bounds(name).expect("its Stop")), stood);
        }
    }

    /// A child has a row in the list but none in the feed, so its pick shows the call that lists it.
    #[gpui::test]
    fn a_pick_of_a_child_in_the_subagents_list_shows_its_call(cx: &mut gpui::TestAppContext) {
        use crate::daemon;
        use gpui::AppContext as _;
        cx.update(gpui_base::init);
        let session = "s-pick-child-test";
        let mut items = vec![json!({"id": "u1", "kind": "user", "text": "Look into it"}), call_with_children()];
        items.extend((0..60).map(|i| json!({"id": format!("a{i}"), "kind": "assistant", "text": format!("Reply {i}.\n\nA second paragraph.")})));
        daemon::set_conversation(session, "pi", json!({"view": "conversation", "agent": "pi", "status": "working", "items": items}));
        let (pane, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| super::ConversationView::from_props(&json!({"session": session, "agent": "pi"}), window, cx));
            Pane(view)
        });
        redraw(cx);
        let view = pane.read_with(cx, |p, _| p.0.clone());
        let entries = daemon::with_conversation(session, "pi", |c| c.map(|c| menu_entries(ChipMenu::Subagents, &c.view, &c.items, &Default::default()))).unwrap();
        let row = entries.into_iter().find_map(|e| if let crate::ui::MenuEntry::Item { id, label, .. } = e { (label.as_ref() == "Map it").then_some(id) } else { None });
        let run = super::run_key("call");
        assert!(view.read_with(cx, |v, _| v.list.is_following_tail() && !v.open.contains(&run)));
        view.update(cx, |view, cx| view.pick_from_menu(ChipMenu::Subagents, &row.expect("the child has a row"), cx));
        redraw(cx);
        assert!(view.read_with(cx, |v, _| !v.list.is_following_tail() && v.open.contains(&run)), "the feed left its end for the call, and its run is open");
    }

    /// t-8vysblc4: in a long conversation the list never measures every row, and the jump button never showed. It
    /// shows once the person reads more than a pane's height up, new items then leave the view where it is and mark
    /// the button, and the jump follows the end again.
    #[gpui::test]
    fn the_jump_button_shows_a_screen_up_and_new_items_do_not_move_the_view(cx: &mut gpui::TestAppContext) {
        use crate::daemon;
        use gpui::AppContext as _;
        cx.update(gpui_base::init);
        let items: Vec<serde_json::Value> =
            (0..300).map(|i| json!({"id": format!("a{i}"), "kind": "assistant", "text": format!("Reply {i}.\n\nA second paragraph so each reply takes a few lines.")})).collect();
        daemon::set_conversation("s-jump-test", "claude", json!({"view": "conversation", "agent": "claude", "status": "idle", "items": items}));
        let (pane, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| super::ConversationView::from_props(&json!({"session": "s-jump-test", "agent": "claude"}), window, cx));
            Pane(view)
        });
        redraw(cx);
        let view = pane.read_with(cx, |p, _| p.0.clone());
        let shown = |cx: &mut gpui::VisualTestContext| view.read_with(cx, |v, _| v.jump_shown.get());
        let scroll_by = |by: gpui::Pixels, cx: &mut gpui::VisualTestContext| {
            view.read_with(cx, |v, _| v.list.scroll_by(by));
            redraw(cx);
        };
        assert!(!shown(cx) && view.read_with(cx, |v, _| v.list.is_following_tail()), "at the end the view follows and has no button");
        let pane_height = view.read_with(cx, |v, _| v.list.viewport_bounds().size.height);
        scroll_by(-pane_height / 2.0, cx);
        assert!(!shown(cx), "half a pane up is still close to the end");
        scroll_by(-pane_height * 2.0, cx);
        assert!(shown(cx), "more than a pane up shows the button");

        let top = view.read_with(cx, |v, _| v.list.scroll_px_offset_for_scrollbar().y);
        daemon::apply_event_for_test(json!({"seq": 1, "machine": "local", "type": "conversation.item",
            "data": {"session": "s-jump-test", "machine": "local", "agent_name": "claude", "item": {"id": "late", "kind": "assistant", "text": "New output."}}}));
        view.update(cx, |view, _| {
            let _ = view.sync_list();
        });
        redraw(cx);
        let (after, following, unseen) = view.read_with(cx, |v, _| (v.list.scroll_px_offset_for_scrollbar().y, v.list.is_following_tail(), v.unseen));
        assert_eq!((after, following, unseen), (top, false, 1), "new output leaves the view where the person reads and marks the button");
        assert!(shown(cx));

        view.update(cx, |view, cx| view.jump_to_latest(cx));
        redraw(cx);
        let (following, unseen) = view.read_with(cx, |v, _| (v.list.is_following_tail(), v.unseen));
        assert!(following && unseen == 0 && !shown(cx), "the jump follows the end again and the button goes");
    }

    /// t-k091cqm7: a call that a tool makes after the person's message comes in above it. What someone reads further down stays still.
    #[gpui::test]
    fn a_row_that_comes_in_above_does_not_move_what_the_person_reads(cx: &mut gpui::TestAppContext) {
        use crate::daemon;
        use gpui::AppContext as _;
        cx.update(gpui_base::init);
        let session = "s-row-above";
        let call = |id: &str, caller: serde_json::Value| json!({"id": id, "kind": "tool", "tool": {"name": "read", "input": {"path": "a.rs"}, "status": "done", "nested_in": caller}});
        let mut items = vec![json!({"id": "u1", "kind": "user", "text": "Go"}), call("c", serde_json::Value::Null), call("c/1", json!("c"))];
        items.extend((0..60).map(|n| json!({"id": format!("a{n}"), "kind": "assistant", "text": format!("Reply {n}.")})));
        let view_of = |items: &[serde_json::Value]| json!({"session": session, "machine": "local", "agent_name": "pi", "view": "conversation", "agent": "pi", "status": "working", "items": items});
        daemon::set_conversation(session, "pi", view_of(&items));
        let (pane, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| super::ConversationView::from_props(&json!({"session": session, "agent": "pi"}), window, cx));
            Pane(view)
        });
        redraw(cx);
        let view = pane.read_with(cx, |p, _| p.0.clone());
        view.read_with(cx, |v, _| v.list.scroll_by(gpui::px(-700.0)));
        redraw(cx);
        let top = |cx: &mut gpui::VisualTestContext| view.read_with(cx, |v, _| v.list.logical_scroll_top());
        let before = top(cx);
        assert!(before.item_ix > 3 && !view.read_with(cx, |v, _| v.list.is_following_tail()), "{before:?}");

        items.insert(3, call("c/2", json!("c")));
        daemon::apply_event_for_test(json!({"seq": 1, "machine": "local", "type": "conversation.changed", "data": view_of(&items)}));
        view.update(cx, |view, _| {
            let _ = view.sync_list();
        });
        redraw(cx);
        let after = top(cx);
        assert_eq!((after.item_ix, after.offset_in_item), (before.item_ix + 1, before.offset_in_item));
        assert_eq!(view.read_with(cx, |v, _| v.list.item_count()), items.len() + 1);
    }

    #[gpui::test]
    fn a_row_that_comes_in_above_while_the_last_one_grows_does_not_move_what_the_person_reads(cx: &mut gpui::TestAppContext) {
        use crate::daemon;
        use gpui::AppContext as _;
        cx.update(gpui_base::init);
        let session = "s-row-above-grows";
        let call = |id: &str, caller: serde_json::Value| json!({"id": id, "kind": "tool", "tool": {"name": "read", "input": {"path": "a.rs"}, "status": "done", "nested_in": caller}});
        let mut items = vec![json!({"id": "u1", "kind": "user", "text": "Go"}), call("c", serde_json::Value::Null), call("c/1", json!("c"))];
        items.extend((0..60).map(|n| json!({"id": format!("a{n}"), "kind": "assistant", "text": format!("Reply {n}.")})));
        let view_of = |items: &[serde_json::Value]| json!({"session": session, "machine": "local", "agent_name": "pi", "view": "conversation", "agent": "pi", "status": "working", "items": items});
        daemon::set_conversation(session, "pi", view_of(&items));
        let (pane, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| super::ConversationView::from_props(&json!({"session": session, "agent": "pi"}), window, cx));
            Pane(view)
        });
        redraw(cx);
        let view = pane.read_with(cx, |p, _| p.0.clone());
        view.read_with(cx, |v, _| v.list.scroll_by(gpui::px(-700.0)));
        redraw(cx);
        let top = |cx: &mut gpui::VisualTestContext| view.read_with(cx, |v, _| v.list.logical_scroll_top());
        let before = top(cx);
        assert!(before.item_ix > 3 && !view.read_with(cx, |v, _| v.list.is_following_tail()), "{before:?}");

        items.insert(3, call("c/2", json!("c")));
        items.last_mut().unwrap()["text"] = json!("Reply 59. And more.");
        daemon::apply_event_for_test(json!({"seq": 1, "machine": "local", "type": "conversation.changed", "data": view_of(&items)}));
        view.update(cx, |view, _| {
            let _ = view.sync_list();
        });
        redraw(cx);
        let after = top(cx);
        assert_eq!((after.item_ix, after.offset_in_item), (before.item_ix + 1, before.offset_in_item));
    }

    /// t-u0xhz4by: a pane opened on this machine's session by its qualified id (`local/s-1`) follows the daemon's
    /// events, which name the session bare, instead of staying on its first answer.
    #[gpui::test]
    fn a_pane_opened_with_a_qualified_local_id_follows_the_conversations_events(cx: &mut gpui::TestAppContext) {
        use crate::daemon;
        use gpui::AppContext as _;
        cx.update(gpui_base::init);
        daemon::set_conversation("s-qualified-test", "claude", json!({"view": "conversation", "agent": "claude", "status": "starting", "items": []}));
        let (pane, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| super::ConversationView::from_props(&json!({"session": "local/s-qualified-test", "agent": "claude"}), window, cx));
            Pane(view)
        });
        redraw(cx);
        let view = pane.read_with(cx, |p, _| p.0.clone());
        assert_eq!(view.read_with(cx, |v, _| v.session.clone()), "s-qualified-test", "the pane keeps the id the app keys conversations by");
        daemon::apply_event_for_test(json!({"seq": 1, "machine": "local", "type": "conversation.item",
            "data": {"session": "local/s-qualified-test", "machine": "local", "agent_name": "claude", "item": {"id": "a1", "kind": "assistant", "text": "Ready."}}}));
        let drawn = view.update(cx, |view, _| {
            view.sync_list();
            view.seen_items.len()
        });
        assert_eq!(drawn, 1, "the event's item reaches the pane");
    }

    /// t-mbizd9rv: after a restart the view stopped at row 188 of 613. The daemon's full list, sent when its replay caught
    /// up, reached the app before the answer to the view's read, which held only the rows replayed so far. The view
    /// holds every row of the chat, the last at the bottom.
    #[gpui::test]
    fn a_long_chat_whose_full_list_beat_the_reads_answer_shows_every_row_to_the_end(cx: &mut gpui::TestAppContext) {
        use crate::daemon;
        use gpui::AppContext as _;
        cx.update(gpui_base::init);
        let session = "s-long-chat-test";
        let all = super::long_chat_fixture();
        let rows = all.as_array().unwrap().len();
        daemon::begin_conversation_read(session, "claude");
        daemon::apply_event_for_test(json!({"seq": 1, "machine": "local", "type": "conversation.changed",
            "data": {"session": session, "machine": "local", "agent_name": "claude", "view": "conversation", "agent": "claude", "status": "idle", "items": all}}));
        let partial: Vec<serde_json::Value> = all.as_array().unwrap()[..189].to_vec();
        daemon::set_conversation(session, "claude", json!({"view": "conversation", "agent": "claude", "status": "working", "items": partial}));

        let (pane, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| super::ConversationView::from_props(&json!({"session": session, "agent": "claude"}), window, cx));
            Pane(view)
        });
        let view = pane.read_with(cx, |p, _| p.0.clone());
        view.update(cx, |view, _| view.sync_list());
        redraw(cx);
        let (held, list_rows, following, last) = view.read_with(cx, |view, _| {
            let last = daemon::with_conversation(session, "claude", |c| c.and_then(|c| c.items.last()).map(|i| i["id"].clone()));
            (view.seen_items.len(), view.list.item_count(), view.list.is_following_tail(), last)
        });
        assert_eq!(held, rows, "every row the daemon has");
        assert_eq!(list_rows, rows + 1, "one list row per item and the tail row");
        assert!(following, "the view stays at the bottom");
        assert_eq!(last, Some(all[rows - 1]["id"].clone()), "the newest row is the last");
    }

    /// t-pchklviz: the turns before the newest `/clear` fold behind one row that says the agent no longer sees them,
    /// and opened they show dimmed under it; the clear and what follows draw as usual.
    #[test]
    fn the_rows_before_the_newest_clear_fold_behind_one_row_that_opens_them() {
        use super::{BeforeClear, before_clear, before_clear_label, last_clear};
        let items = json!([
            {"id": "u1", "kind": "user", "text": "Fix the proxy"},
            {"id": "c0", "kind": "event", "event": {"kind": "cleared"}},
            {"id": "a1", "kind": "assistant", "text": "Done."},
            {"id": "s1", "kind": "event", "event": {"kind": "slash", "summary": "/clear"}},
            {"id": "c1", "kind": "event", "event": {"kind": "cleared", "summary": "Context cleared"}},
            {"id": "u2", "kind": "user", "text": "Start again"},
        ]);
        let cleared = last_clear(items.as_array().unwrap());
        assert_eq!(cleared, Some(4), "the newest clear counts");
        let folded: Vec<_> = (0..6).map(|ix| before_clear(ix, cleared, false)).collect();
        assert_eq!(folded, [BeforeClear::Folded(4), BeforeClear::Hidden, BeforeClear::Hidden, BeforeClear::Hidden, BeforeClear::After, BeforeClear::After]);
        let open: Vec<_> = (0..6).map(|ix| before_clear(ix, cleared, true)).collect();
        assert_eq!(open, [BeforeClear::OpenFirst(4), BeforeClear::Open, BeforeClear::Open, BeforeClear::Open, BeforeClear::After, BeforeClear::After]);
        assert_eq!(before_clear(0, None, false), BeforeClear::After, "no clear, nothing folds");
        assert_eq!(before_clear_label(4), "4 earlier rows from before the clear; the agent no longer sees them");
        assert_eq!(before_clear_label(1), "1 earlier row from before the clear; the agent no longer sees them");
    }

    /// When the app's event stream lags, the daemon sends a snapshot in place of the lost events, and a snapshot has no
    /// conversations. The view reads the conversation again, which brings back the lost items and the turn's end, so
    /// the working row clears.
    #[gpui::test]
    fn a_conversation_that_lost_events_is_read_again_and_shows_the_turn_end(cx: &mut gpui::TestAppContext) {
        use crate::daemon;
        use gpui::AppContext as _;
        cx.update(gpui_base::init);
        let session = "s-lost-events-test";
        let bash = json!({"id": "b1", "kind": "tool", "tool": {"name": "Bash", "status": "running", "input": {"command": "ktrl task list"}}, "started_at": 1000});
        daemon::set_conversation(session, "claude", json!({"view": "conversation", "agent": "claude", "status": "working", "items": [bash]}));
        let (pane, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| super::ConversationView::from_props(&json!({"session": session, "agent": "claude"}), window, cx));
            Pane(view)
        });
        let view = pane.read_with(cx, |p, _| p.0.clone());
        view.update(cx, |view, _| view.load = crate::ui::Load::Ready(()));
        assert!(!view.read_with(cx, |view, _| view.read_again()), "nothing lost yet");

        daemon::apply_snapshot_for_test(7, json!({"machine": "local", "sessions": [], "runs": []}));
        assert!(view.read_with(cx, |view, _| view.read_again()), "the lost events send the view to read again");

        let done = json!({"id": "b1", "kind": "tool", "tool": {"name": "Bash", "status": "done", "input": {"command": "ktrl task list"}}, "started_at": 1000, "ended_at": 2000});
        let items = json!([{"id": "u1", "kind": "user", "text": "Hello world"}, done, {"id": "a1", "kind": "assistant", "text": "The chat holds the lane."}]);
        daemon::set_conversation(session, "claude", json!({"view": "conversation", "agent": "claude", "status": "idle", "items": items}));
        assert!(!view.read_with(cx, |view, _| view.read_again()), "the read is current");
        let (status, texts, run) = daemon::with_conversation(session, "claude", |c| {
            let c = c.expect("held");
            (c.view["status"].clone(), c.items.iter().filter_map(|i| i["text"].as_str()).map(str::to_owned).collect::<Vec<_>>(), super::summarize_run(&c.items[1..2]))
        });
        assert_eq!(status, "idle");
        assert_eq!(texts, ["Hello world", "The chat holds the lane."], "the earlier message and the reply show");
        assert!(!run.live, "the run is over: {run:?}");
    }

    /// t-ab80b7bk: the activity line is the transcript's last row, under the latest message, and no band between the
    /// transcript and the composer keeps room for it, with or without a turn running.
    #[gpui::test]
    fn the_activity_line_is_the_transcripts_last_row_and_keeps_no_band_above_the_composer(cx: &mut gpui::TestAppContext) {
        use crate::daemon;
        use gpui::AppContext as _;
        cx.update(gpui_base::init);
        let session = "s-tail-row-test";
        let reply = |activity: Option<&str>| {
            json!({"view": "conversation", "agent": "claude", "status": if activity.is_some() { "working" } else { "idle" }, "activity": activity,
                   "items": [{"id": "u1", "kind": "user", "text": "Run the tests"}, {"id": "a1", "kind": "assistant", "text": "Running them now."}]})
        };
        daemon::set_conversation(session, "claude", reply(Some("Running the tests")));
        let (pane, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| super::ConversationView::from_props(&json!({"session": session, "agent": "claude"}), window, cx));
            Pane(view)
        });
        redraw(cx);
        let items = cx.debug_bounds("conversation-items").expect("the transcript drawn");
        let composer = cx.debug_bounds("conversation-composer-area").expect("the composer drawn");
        let live = cx.debug_bounds("conversation-live").expect("a running turn shows its activity");
        assert!(items.contains(&live.origin) && live.bottom() <= items.bottom(), "the activity line is inside the transcript: {live:?} in {items:?}");
        assert_eq!(items.bottom(), composer.top(), "nothing sits between the transcript and the composer while a turn runs");

        let view = pane.read_with(cx, |p, _| p.0.clone());
        daemon::set_conversation(session, "claude", reply(None));
        view.update(cx, |view, cx| {
            view.sync_list();
            cx.notify();
        });
        redraw(cx);
        assert!(cx.debug_bounds("conversation-live").is_none(), "an idle conversation has no activity line");
        let items = cx.debug_bounds("conversation-items").expect("the transcript drawn");
        let composer = cx.debug_bounds("conversation-composer-area").expect("the composer drawn");
        assert_eq!(items.bottom(), composer.top(), "between turns the transcript still runs to the composer's edge");
    }

    #[gpui::test]
    fn a_replys_copy_actions_sit_under_its_text_and_never_cover_it(cx: &mut gpui::TestAppContext) {
        use crate::daemon;
        use gpui::AppContext as _;
        cx.update(gpui_base::init);
        let session = "s-reply-actions-test";
        let long = "The banner reads **Retry-After** now, and the form maps a 429 to its own message. ".repeat(6);
        daemon::set_conversation(
            session,
            "claude",
            json!({"view": "conversation", "agent": "claude", "status": "idle",
                   "items": [{"id": "u1", "kind": "user", "text": "Is the 429 handled?"}, {"id": "a1", "kind": "assistant", "text": long}, {"id": "u2", "kind": "user", "text": "Thanks"}]}),
        );
        let (pane, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| super::ConversationView::from_props(&json!({"session": session, "agent": "claude"}), window, cx));
            Pane(view)
        });
        redraw(cx);
        let answer = cx.debug_bounds("conversation-answer-a1").expect("the reply drawn");
        let copy = cx.debug_bounds("copy-reply-a1").expect("Copy keeps its place while hidden");
        let plain = cx.debug_bounds("conversation-copy-plain-a1").expect("Plain text keeps its place while hidden");
        for (name, action) in [("Copy", copy), ("Plain text", plain)] {
            assert!(!answer.intersects(&action), "{name} {action:?} covers the reply's text {answer:?}");
            assert!(action.top() >= answer.bottom(), "{name} sits under the reply: {action:?} vs {answer:?}");
        }

        cx.simulate_mouse_move(answer.center(), None, gpui::Modifiers::none());
        redraw(cx);
        assert_eq!(cx.debug_bounds("conversation-answer-a1"), Some(answer), "hovering the reply never moves its text");
        assert_eq!(cx.debug_bounds("copy-reply-a1"), Some(copy), "hovering shows the actions where they already were");

        let view = pane.read_with(cx, |p, _| p.0.clone());
        let [_, plain_focus] = view.read_with(cx, |v, _| v.reply_focus.borrow()["a1"].clone());
        cx.update(|window, cx| window.focus(&plain_focus, cx));
        redraw(cx);
        crate::ui::switch::tests::press(cx, "enter");
        assert_eq!(cx.read_from_clipboard().and_then(|c| c.text()).as_deref(), Some(super::markdown_to_plain(&long).as_str()), "Enter on the focused Plain text copies the reply as plain text");
    }

    /// A pane with the window's text selection layer, which the app's mod roots paint: without one a drag selects nothing.
    struct SelectingPane(gpui::Entity<super::ConversationView>);

    impl gpui::Render for SelectingPane {
        fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl gpui::IntoElement {
            use gpui::{ParentElement as _, Styled as _};
            gpui::div().w(gpui::px(720.0)).h(gpui::px(600.0)).child(gpui_base::TextSelectionLayer).child(self.0.clone())
        }
    }

    /// A conversation with one reply, the keyboard on its composer and "untouched" on the clipboard.
    fn reply_with_the_composer_focused<'a>(cx: &'a mut gpui::TestAppContext, session: &str) -> (gpui::Entity<super::ConversationView>, &'a mut gpui::VisualTestContext) {
        use crate::daemon;
        use gpui::AppContext as _;
        cx.update(gpui_base::init);
        daemon::set_conversation(
            session,
            "claude",
            json!({"view": "conversation", "agent": "claude", "status": "idle",
                   "items": [{"id": "u1", "kind": "user", "text": "Is the 429 handled?"}, {"id": "a1", "kind": "assistant", "text": "The banner reads Retry-After now, and the form maps a 429 to its own message."}]}),
        );
        let (pane, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| super::ConversationView::from_props(&json!({"session": session, "agent": "claude"}), window, cx));
            SelectingPane(view)
        });
        let view = pane.read_with(cx, |p, _| p.0.clone());
        redraw(cx);
        cx.update(|window, cx| {
            let composer = view.read(cx).focus_target(cx);
            window.focus(&composer, cx);
        });
        redraw(cx);
        cx.update(|_, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string("untouched".into())));
        (view, cx)
    }

    fn drag(cx: &mut gpui::VisualTestContext, from: gpui::Point<gpui::Pixels>, to: gpui::Point<gpui::Pixels>) {
        use gpui::{Modifiers, MouseButton};
        cx.simulate_mouse_move(from, None, Modifiers::none());
        cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(to, Some(MouseButton::Left), Modifiers::none());
        cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
        redraw(cx);
    }

    fn clipboard(cx: &mut gpui::VisualTestContext) -> Option<String> {
        cx.read_from_clipboard().and_then(|c| c.text())
    }

    fn selected(cx: &mut gpui::VisualTestContext) -> String {
        cx.update(gpui_base::TextSelection::selected_text)
    }

    /// t-uh4t8vl6: a drag pressed beside a reply's text, not on it, selects the text it reaches but leaves the
    /// keyboard on the composer. Cmd-C there copied nothing.
    #[gpui::test]
    fn a_selection_dragged_in_from_beside_a_reply_copies_with_the_composer_focused(cx: &mut gpui::TestAppContext) {
        let (view, cx) = reply_with_the_composer_focused(cx, "s-copy-beside-test");
        let answer = cx.debug_bounds("conversation-answer-a1").expect("the reply drawn");
        drag(cx, gpui::point(answer.left() - gpui::px(6.0), answer.top() + gpui::px(4.0)), gpui::point(answer.left() + gpui::px(240.0), answer.center().y));
        let shown = selected(cx);
        assert!(shown.contains("banner"), "the drag selected the reply: {shown:?}");
        assert!(cx.update(|window, cx| view.read(cx).focus_target(cx).is_focused(window)), "the composer kept the keyboard");
        crate::ui::switch::tests::press(cx, "cmd-c");
        assert_eq!(clipboard(cx).as_deref(), Some(shown.trim()));
    }

    /// t-uh4t8vl6: a selection made on a reply's text, then the keyboard handed back to the composer while the
    /// selection stays, as the window's `restore_focus` and page sync do. Cmd-C copies it.
    #[gpui::test]
    fn a_selection_still_shown_copies_after_the_keyboard_went_back_to_the_composer(cx: &mut gpui::TestAppContext) {
        let (view, cx) = reply_with_the_composer_focused(cx, "s-copy-refocus-test");
        let answer = cx.debug_bounds("conversation-answer-a1").expect("the reply drawn");
        drag(cx, answer.origin + gpui::point(gpui::px(2.0), gpui::px(4.0)), answer.bottom_right() - gpui::point(gpui::px(2.0), gpui::px(2.0)));
        assert!(!cx.update(|window, cx| view.read(cx).focus_target(cx).is_focused(window)), "a drag on the text takes the keyboard");
        cx.update(|window, cx| {
            let composer = view.read(cx).focus_target(cx);
            window.focus(&composer, cx);
        });
        redraw(cx);
        let shown = selected(cx);
        assert!(shown.contains("Retry-After"), "the selection still shows: {shown:?}");
        crate::ui::switch::tests::press(cx, "cmd-c");
        assert_eq!(clipboard(cx).as_deref(), Some(shown.trim()));
    }

    /// t-uh4t8vl6: the copy that `AppWindow::copy_key` makes when no terminal takes Cmd-C: a reply's selection, and the
    /// clipboard as it was when nothing is selected. The key path into `copy_key` is not driven here: no test builds an
    /// `AppWindow`.
    #[gpui::test]
    fn copy_text_selection_copies_the_shown_selection_and_never_an_empty_one(cx: &mut gpui::TestAppContext) {
        let (_, cx) = reply_with_the_composer_focused(cx, "s-copy-window-test");
        assert!(!cx.update(crate::window::copy_text_selection), "nothing selected copies nothing");
        assert_eq!(clipboard(cx).as_deref(), Some("untouched"));
        let answer = cx.debug_bounds("conversation-answer-a1").expect("the reply drawn");
        drag(cx, answer.origin + gpui::point(gpui::px(2.0), gpui::px(4.0)), gpui::point(answer.left() + gpui::px(240.0), answer.center().y));
        cx.update(|window, cx| {
            let plain = cx.focus_handle();
            window.focus(&plain, cx);
        });
        let shown = selected(cx);
        assert!(shown.contains("banner"), "{shown:?}");
        assert!(cx.update(crate::window::copy_text_selection));
        assert_eq!(clipboard(cx).as_deref(), Some(shown.trim()));
    }

    /// Cut in a text box with nothing selected leaves the clipboard as it was (`is_copyable` needs a selection).
    #[gpui::test]
    fn cut_with_nothing_selected_leaves_the_clipboard(cx: &mut gpui::TestAppContext) {
        let (_, cx) = reply_with_the_composer_focused(cx, "s-cut-nothing-test");
        crate::ui::switch::tests::press(cx, "cmd-x");
        assert_eq!(clipboard(cx).as_deref(), Some("untouched"));
    }

    /// t-uh4t8vl6: Cmd-C with nothing selected anywhere leaves the clipboard as it was.
    #[gpui::test]
    fn copy_with_nothing_selected_leaves_the_clipboard(cx: &mut gpui::TestAppContext) {
        let (_, cx) = reply_with_the_composer_focused(cx, "s-copy-nothing-test");
        crate::ui::switch::tests::press(cx, "cmd-c");
        assert_eq!(clipboard(cx).as_deref(), Some("untouched"));
    }

    fn open_card(view: &gpui::Entity<super::ConversationView>, cx: &mut gpui::VisualTestContext, id: &str, all: &str) {
        view.update(cx, |view, cx| {
            view.open.extend([super::run_key(id), id.to_owned(), all.to_owned()]);
            view.sync_list();
            view.list.remeasure();
            cx.notify();
        });
        redraw(cx);
    }

    fn ask_view<'a>(cx: &'a mut gpui::TestAppContext, session: &str, questions: serde_json::Value) -> (gpui::Entity<super::ConversationView>, &'a mut gpui::VisualTestContext) {
        use crate::daemon;
        use gpui::AppContext as _;
        cx.update(gpui_base::init);
        let ask = json!({"id": "q1", "kind": "tool", "tool": {"name": "AskUserQuestion", "status": "asking", "request": "r1", "input": {"questions": questions}}});
        daemon::set_conversation(session, "claude", json!({"view": "conversation", "agent": "claude", "status": "blocked", "items": [{"id": "u1", "kind": "user", "text": "Add limits"}, ask]}));
        let (pane, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| super::ConversationView::from_props(&json!({"session": session, "agent": "claude"}), window, cx));
            Pane(view)
        });
        let view = pane.read_with(cx, |p, _| p.0.clone());
        redraw(cx);
        (view, cx)
    }

    #[gpui::test]
    fn an_approval_shows_the_agents_reason_as_its_words_above_allow(cx: &mut gpui::TestAppContext) {
        use crate::daemon;
        use gpui::AppContext as _;
        cx.update(gpui_base::init);
        let session = "s-ask-reason-test";
        let ask =
            |id: &str, reason: Option<&str>| json!({"id": id, "kind": "tool", "tool": {"name": "Shell", "status": "asking", "request": id, "input": {"command": "cargo test"}, "reason": reason}});
        let items = json!([{"id": "u1", "kind": "user", "text": "Fix it"}, ask("x1", Some("Run the tests to check the fix")), ask("x2", None)]);
        daemon::set_conversation(session, "codex", json!({"view": "conversation", "agent": "codex", "status": "blocked", "items": items}));
        let (_pane, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| super::ConversationView::from_props(&json!({"session": session, "agent": "codex"}), window, cx));
            Pane(view)
        });
        redraw(cx);
        let reason = cx.debug_bounds("conversation-ask-reason-x1").expect("the reason shows on the ask");
        let allow = cx.debug_bounds("conversation-allow-x1").expect("the ask can be allowed");
        assert!(reason.bottom() <= allow.top(), "the reason reads before the answer");
        assert!(cx.debug_bounds("conversation-ask-reason-x2").is_none(), "an ask without a reason shows none");
    }

    /// t-du0xurze: the send button stops the turn only while the agent works and there is nothing to send. A message
    /// or an attachment always sends, so a person can queue one mid-turn, and a view that can't be written rests.
    #[test]
    fn the_send_button_stops_only_a_running_turn_with_an_empty_composer() {
        use super::{SendLook, send_look};
        assert_eq!(send_look(true, false, false), SendLook::Rest);
        assert_eq!(send_look(true, true, false), SendLook::Ready);
        assert_eq!(send_look(true, false, true), SendLook::Stop);
        assert_eq!(send_look(true, true, true), SendLook::Ready, "a message typed while the agent works still sends");
        assert_eq!(send_look(false, true, true), SendLook::Rest);
        assert_eq!(send_look(false, false, true), SendLook::Rest);
    }

    /// The button in the pane: stop while the agent works, send as soon as there is text, and a click on stop asks
    /// the daemon to interrupt.
    #[gpui::test]
    fn the_send_button_becomes_stop_while_the_agent_works(cx: &mut gpui::TestAppContext) {
        use crate::daemon;
        use gpui::AppContext as _;
        cx.update(gpui_base::init);
        let session = "s-send-stop-test";
        let shown = |status: &str| json!({"view": "conversation", "agent": "claude", "status": status, "items": [{"id": "u1", "kind": "user", "text": "Add limits"}]});
        daemon::set_conversation(session, "claude", shown("working"));
        let (pane, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| super::ConversationView::from_props(&json!({"session": session, "agent": "claude"}), window, cx));
            Pane(view)
        });
        let view = pane.read_with(cx, |p, _| p.0.clone());
        redraw(cx);
        let stop = cx.debug_bounds("conversation-send-stop").expect("the stop look while the agent works");
        view.update_in(cx, |view, window, cx| {
            view.composer.update(cx, |s, cx| s.set_value("and tests", window, cx));
            view.composer_changed(cx);
        });
        redraw(cx);
        let ready = cx.debug_bounds("conversation-send-ready").expect("text in the composer brings send back");
        assert_eq!(ready, stop, "one button in one place");
        view.update_in(cx, |view, window, cx| {
            view.composer.update(cx, |s, cx| s.set_value("", window, cx));
            view.composer_changed(cx);
        });
        daemon::set_conversation(session, "claude", shown("idle"));
        view.update(cx, |_, cx| cx.notify());
        redraw(cx);
        assert_eq!(cx.debug_bounds("conversation-send-rest").expect("nothing to send or stop"), stop);
    }

    #[test]
    fn the_placeholder_names_the_agent_and_the_marks_it_completes() {
        use super::placeholder_words;
        assert_eq!(placeholder_words(&json!({"agent": "claude", "commands": [{"insert": "/clear"}]})), "Message Claude. @ files, / commands, ! shell");
        assert_eq!(placeholder_words(&json!({"agent": "codex", "commands": [{"insert": "/new"}, {"insert": "$review"}]})), "Message Codex. @ files, / commands, $ skills, ! shell");
        assert_eq!(placeholder_words(&json!({"agent": ""})), "Message");
    }

    /// A conversation with nothing said shows the new-chat state in the feed's room, with the composer where it
    /// always is; the first item brings the feed.
    #[gpui::test]
    fn a_conversation_with_nothing_said_shows_the_new_chat_state(cx: &mut gpui::TestAppContext) {
        use crate::daemon;
        use gpui::AppContext as _;
        cx.update(gpui_base::init);
        let session = "s-new-chat-test";
        daemon::set_conversation(session, "claude", json!({"view": "conversation", "agent": "claude", "status": "idle", "items": []}));
        let (pane, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| super::ConversationView::from_props(&json!({"session": session, "agent": "claude"}), window, cx));
            Pane(view)
        });
        let view = pane.read_with(cx, |p, _| p.0.clone());
        redraw(cx);
        assert!(cx.debug_bounds("conversation-new").is_some() && cx.debug_bounds("conversation-items").is_none());
        let composer = cx.debug_bounds("conversation-composer-area").expect("the composer");
        assert_eq!(view.read_with(cx, |v, _| v.placeholder.clone()), "Message Claude. @ files, / commands, ! shell");
        daemon::set_conversation(session, "claude", json!({"view": "conversation", "agent": "claude", "status": "working", "items": [{"id": "u1", "kind": "user", "text": "Add limits"}]}));
        view.update(cx, |_, cx| cx.notify());
        redraw(cx);
        assert!(cx.debug_bounds("conversation-new").is_none() && cx.debug_bounds("conversation-items").is_some());
        assert_eq!(cx.debug_bounds("conversation-composer-area").expect("the composer"), composer, "the composer does not move");
    }

    /// t-gl6xmkls: a `!` in the composer puts where the command runs at the left of the line under it, and taking it
    /// out clears it. The line itself stays, with the session's meter and mode (t-du0xurze).
    #[gpui::test]
    fn a_bang_in_the_composer_shows_where_the_command_runs(cx: &mut gpui::TestAppContext) {
        use crate::daemon;
        use gpui::AppContext as _;
        cx.update(gpui_base::init);
        let session = "s-bang-test";
        daemon::set_conversation(session, "claude", json!({"view": "conversation", "agent": "claude", "status": "idle", "items": []}));
        let (pane, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| super::ConversationView::from_props(&json!({"session": session, "agent": "claude"}), window, cx));
            Pane(view)
        });
        let view = pane.read_with(cx, |p, _| p.0.clone());
        redraw(cx);
        let context = cx.debug_bounds("conversation-context").expect("the context line");
        assert!(cx.debug_bounds("conversation-shell-hint").is_none());
        let typed = |text: &'static str, view: &gpui::Entity<super::ConversationView>, cx: &mut gpui::VisualTestContext| {
            view.update_in(cx, |view, window, cx| {
                view.composer.update(cx, |s, cx| s.set_value(text, window, cx));
                view.composer_changed(cx);
            });
            redraw(cx);
        };
        typed("!ls", &view, cx);
        let hint = cx.debug_bounds("conversation-shell-hint").expect("the shell hint");
        assert_eq!(cx.debug_bounds("conversation-context").expect("the line stays"), context, "nothing moves");
        assert!(hint.top() >= context.top() && hint.bottom() <= context.bottom() && hint.left() >= context.left(), "the hint sits in the line: {hint:?} in {context:?}");
        typed("ls", &view, cx);
        assert_eq!(cx.debug_bounds("conversation-context"), Some(context));
        assert!(cx.debug_bounds("conversation-shell-hint").is_none());
    }

    fn command_view<'a>(cx: &'a mut gpui::TestAppContext, session: &str) -> (gpui::Entity<super::ConversationView>, &'a mut gpui::VisualTestContext) {
        command_view_with(cx, session, json!([]))
    }

    fn command_view_with<'a>(cx: &'a mut gpui::TestAppContext, session: &str, items: serde_json::Value) -> (gpui::Entity<super::ConversationView>, &'a mut gpui::VisualTestContext) {
        use crate::daemon;
        use gpui::AppContext as _;
        cx.update(gpui_base::init);
        let commands = json!([
            {"name": "clear", "insert": "/clear", "description": "Start a new conversation", "kind": "command"},
            {"name": "compact", "insert": "/compact", "hint": "[instructions]", "description": "Summarize the conversation", "kind": "command"},
        ]);
        daemon::set_conversation(session, "claude", json!({"view": "conversation", "agent": "claude", "status": "idle", "items": items, "commands": commands}));
        let (pane, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| super::ConversationView::from_props(&json!({"session": session, "agent": "claude"}), window, cx));
            Pane(view)
        });
        let view = pane.read_with(cx, |p, _| p.0.clone());
        redraw(cx);
        (view, cx)
    }

    fn type_text(view: &gpui::Entity<super::ConversationView>, cx: &mut gpui::VisualTestContext, text: &str) {
        view.update_in(cx, |view, window, cx| {
            view.composer.update(cx, |s, cx| {
                s.set_value(text.to_owned(), window, cx);
                s.set_selected_range(text.len()..text.len(), cx);
            });
            view.composer_changed(cx);
        });
        redraw(cx);
    }

    fn completion_key(view: &gpui::Entity<super::ConversationView>, cx: &mut gpui::VisualTestContext, key: &'static str) -> bool {
        let keystroke = gpui::Keystroke::parse(key).unwrap();
        let taken = view.update_in(cx, |view, window, cx| view.completion_key(&keystroke, window, cx));
        redraw(cx);
        taken
    }

    fn composer_text(view: &gpui::Entity<super::ConversationView>, cx: &mut gpui::VisualTestContext) -> String {
        view.read_with(cx, |view, cx| view.composer.read(cx).value().to_string())
    }

    fn menu_open(view: &gpui::Entity<super::ConversationView>, cx: &mut gpui::VisualTestContext) -> bool {
        view.read_with(cx, |view, _| view.completion.as_ref().is_some_and(|c| !c.rows.is_empty()))
    }

    /// t-45hou29k: Enter on a whole command sends it at once, as the terminal does; the composer empties.
    #[gpui::test]
    fn enter_on_a_whole_command_sends_it(cx: &mut gpui::TestAppContext) {
        let (view, cx) = command_view(cx, "s-enter-whole");
        type_text(&view, cx, "/clear");
        assert!(menu_open(&view, cx), "the command menu opens");
        assert!(completion_key(&view, cx, "enter"));
        assert!(view.read_with(cx, |view, _| view.error.is_some()), "sent, not only picked: no daemon answers, so the call failed");
        assert_eq!(composer_text(&view, cx), "/clear", "and a failed send gives the words back");
        assert!(!menu_open(&view, cx));
    }

    /// t-45hou29k: Enter on a partial command completes the highlighted one and sends it: /cle runs /clear.
    #[gpui::test]
    fn enter_on_a_partial_command_completes_and_sends_it(cx: &mut gpui::TestAppContext) {
        let (view, cx) = command_view(cx, "s-enter-partial");
        type_text(&view, cx, "/cle");
        let highlighted = view.read_with(cx, |view, _| view.completion.as_ref().map(|c| c.rows[c.at].insert.clone()));
        assert_eq!(highlighted.as_deref(), Some("/clear"));
        assert!(completion_key(&view, cx, "enter"));
        assert!(view.read_with(cx, |view, _| view.error.is_some()), "sent: no daemon answers, so the call failed");
        assert_eq!(composer_text(&view, cx), "/clear", "and a failed send gives the words back");
    }

    /// t-45hou29k: Tab completes without sending and leaves the cursor after a space, so arguments follow.
    #[gpui::test]
    fn tab_completes_a_command_and_leaves_room_for_arguments(cx: &mut gpui::TestAppContext) {
        let (view, cx) = command_view(cx, "s-tab");
        type_text(&view, cx, "/comp");
        assert!(completion_key(&view, cx, "tab"));
        assert_eq!(composer_text(&view, cx), "/compact ");
        let caret = view.read_with(cx, |view, cx| view.composer.read(cx).cursor());
        assert_eq!(caret, "/compact ".len(), "the cursor waits after the space");
        assert!(!menu_open(&view, cx), "the menu closes for the arguments");
        type_text(&view, cx, "/compact keep the plan");
        assert!(!menu_open(&view, cx), "arguments open no menu");
        assert!(!completion_key(&view, cx, "enter"), "Enter with the menu closed is the composer's send, not the menu's");
    }

    /// t-45hou29k: Esc closes the menu and keeps the text; Shift+Enter is left to the composer for a newline.
    #[gpui::test]
    fn escape_closes_the_command_menu_and_shift_enter_is_the_composers(cx: &mut gpui::TestAppContext) {
        let (view, cx) = command_view(cx, "s-esc");
        type_text(&view, cx, "/cl");
        assert!(!completion_key(&view, cx, "shift-enter"), "a modified Enter is the composer's newline");
        assert!(menu_open(&view, cx));
        assert!(completion_key(&view, cx, "down"), "arrows still move the highlight");
        assert!(completion_key(&view, cx, "escape"));
        assert!(!menu_open(&view, cx));
        assert_eq!(composer_text(&view, cx), "/cl", "Esc keeps what was typed");
    }

    fn history_key(view: &gpui::Entity<super::ConversationView>, cx: &mut gpui::VisualTestContext, key: &'static str) -> bool {
        let keystroke = gpui::Keystroke::parse(key).unwrap();
        let taken = view.update_in(cx, |view, window, cx| view.history_key(&keystroke, window, cx));
        redraw(cx);
        taken
    }

    fn sent(texts: &[&str]) -> serde_json::Value {
        texts.iter().enumerate().map(|(n, text)| json!({"id": format!("u{n}"), "kind": "user", "text": text})).collect()
    }

    /// t-aovpu2ah: Up walks back through what the person sent, Down walks forward, and past the newest the draft
    /// comes back as it was.
    #[gpui::test]
    fn up_and_down_walk_the_sent_messages_and_return_to_the_draft(cx: &mut gpui::TestAppContext) {
        let (view, cx) = command_view_with(cx, "s-history-walk", sent(&["first", "second"]));
        type_text(&view, cx, "a draft");
        assert!(history_key(&view, cx, "up"));
        assert_eq!(composer_text(&view, cx), "second");
        assert_eq!(view.read_with(cx, |view, cx| view.composer.read(cx).cursor()), "second".len(), "the caret lands at the end");
        assert!(history_key(&view, cx, "up"));
        assert_eq!(composer_text(&view, cx), "first");
        assert!(history_key(&view, cx, "up"), "the oldest keeps the key");
        assert_eq!(composer_text(&view, cx), "first");
        assert!(history_key(&view, cx, "down"));
        assert_eq!(composer_text(&view, cx), "second");
        assert!(history_key(&view, cx, "down"));
        assert_eq!(composer_text(&view, cx), "a draft");
        assert!(!history_key(&view, cx, "down"), "Down on the draft is the caret's");
        assert!(!history_key(&view, cx, "shift-up"), "a modified arrow is the composer's");
    }

    /// t-xmx7ziu9: what the composer held, words and files, is there again in a new view of the conversation, as after
    /// a quit; an emptied composer leaves nothing to bring back.
    #[gpui::test]
    fn the_unsent_words_and_files_come_back_in_a_new_view(cx: &mut gpui::TestAppContext) {
        use gpui::AppContext as _;
        let shot = crate::mods::test_app_dir().join("draft-shot.png");
        std::fs::write(&shot, b"png").unwrap();
        let (view, cx) = command_view_with(cx, "s-draft-kept", sent(&[]));
        type_text(&view, cx, "half a thought");
        view.update(cx, |view, cx| view.keep_files(vec![shot.clone()], cx));
        crate::conversation_draft::flush();
        let draft_file = view.read_with(cx, |view, _| view.draft_file.clone());
        assert!(draft_file.exists(), "the draft is on disk once the writer catches up");

        let again = cx.update(|window, cx| cx.new(|cx| super::ConversationView::from_props(&json!({"session": "s-draft-kept", "agent": "claude"}), window, cx)));
        cx.run_until_parked();
        assert_eq!(composer_text(&again, cx), "half a thought");
        assert_eq!(again.read_with(cx, |view, cx| view.composer.read(cx).cursor()), "half a thought".len(), "the caret is at the end");
        assert!(again.read_with(cx, |view, _| view.holds_file(&shot)), "the file chip is back");

        type_text(&again, cx, "");
        again.update(cx, |view, cx| view.drop_last_file(cx));
        crate::conversation_draft::flush();
        assert!(!draft_file.exists(), "an emptied composer removes its draft");
    }

    /// t-xmx7ziu9: a recalled message went already, so while it shows, the draft kept is what the person had typed.
    #[gpui::test]
    fn a_recalled_message_is_not_kept_as_the_draft(cx: &mut gpui::TestAppContext) {
        let (view, cx) = command_view_with(cx, "s-draft-recall", sent(&["sent before"]));
        type_text(&view, cx, "half a thought");
        assert!(history_key(&view, cx, "up"));
        assert_eq!(composer_text(&view, cx), "sent before");
        crate::conversation_draft::flush();
        let draft_file = view.read_with(cx, |view, _| view.draft_file.clone());
        assert_eq!(crate::conversation_draft::load(&draft_file).text, "half a thought");
    }

    fn reply_selection(text: &str, range: std::ops::Range<usize>) -> gpui_base::TextViewSelection {
        gpui_base::TextViewSelection {
            text: text.to_owned(),
            source_range: Some(range),
            position: Some(gpui::point(gpui::px(200.0), gpui::px(200.0))),
            anchor: Some(gpui::point(gpui::px(120.0), gpui::px(200.0))),
        }
    }

    /// t-aduul6pd: a selection settled in a reply floats Quote at its end; Quote puts the reply's Markdown in the
    /// composer as a card, the keyboard goes to its comment, and the card and comment are part of the draft.
    #[gpui::test]
    fn quote_on_a_reply_selection_makes_a_card_with_a_comment(cx: &mut gpui::TestAppContext) {
        let reply = "Run `cargo test` first.";
        let (view, cx) = command_view_with(cx, "s-quote-pick", json!([{"id": "a1", "kind": "assistant", "text": reply}]));
        view.update(cx, |view, cx| view.reply_selected("a1", reply, Some(&reply_selection("cargo test first.", 4..23)), cx));
        redraw(cx);
        assert!(cx.debug_bounds("conversation-quote-pick").is_some(), "Quote floats at the selection's end");

        view.update(cx, |view, cx| view.reply_selected("a2", reply, None, cx));
        redraw(cx);
        assert!(cx.debug_bounds("conversation-quote-pick").is_some(), "a selection going in another reply leaves the button");
        view.update(cx, |view, cx| view.reply_selected("a1", reply, None, cx));
        redraw(cx);
        assert!(cx.debug_bounds("conversation-quote-pick").is_none(), "a cleared selection takes the button away");

        view.update(cx, |view, cx| view.reply_selected("a1", reply, Some(&reply_selection("cargo test first.", 4..23)), cx));
        view.update_in(cx, |view, window, cx| view.quote_picked(window, cx));
        redraw(cx);
        assert!(cx.debug_bounds("conversation-quote-0").is_some(), "the quote shows as a card");
        assert!(cx.debug_bounds("conversation-quote-pick").is_none());
        let comment = view.read_with(cx, |view, _| view.quotes[0].comment.clone());
        assert!(cx.update(|window, cx| gpui::Focusable::focus_handle(comment.read(cx), cx).is_focused(window)), "the keyboard is in the comment");
        assert_eq!(view.read_with(cx, |view, _| view.quotes[0].text.clone()), "`cargo test` first.");

        view.update_in(cx, |view, window, cx| {
            comment.update(cx, |s, cx| s.set_value("why first?", window, cx));
            view.keep_draft(cx);
        });
        crate::conversation_draft::flush();
        let draft_file = view.read_with(cx, |view, _| view.draft_file.clone());
        let kept = crate::conversation_draft::load(&draft_file);
        assert_eq!(kept.quotes, [crate::conversation_draft::Quote { text: "`cargo test` first.".to_owned(), comment: "why first?".to_owned() }]);

        view.update(cx, |view, cx| view.remove_quote(0, cx));
        redraw(cx);
        assert!(cx.debug_bounds("conversation-quote-0").is_none(), "the x takes the card away");
    }

    /// t-aduul6pd: Send takes the quote cards with the message; a ! command refuses them, as it refuses files.
    #[gpui::test]
    fn send_takes_the_quotes_and_a_shell_command_refuses_them(cx: &mut gpui::TestAppContext) {
        let (view, cx) = command_view_with(cx, "s-quote-send", sent(&[]));
        let answer = view.update_in(cx, |view, window, cx| view.quote_act(&json!({"text": "the cache is stale", "comment": "Why?"}), window, cx));
        assert_eq!(answer, Ok(json!({"quotes": 1})));
        assert!(view.update_in(cx, |view, window, cx| view.quote_act(&json!({"text": "  "}), window, cx)).is_err(), "nothing to quote is refused");

        type_text(&view, cx, "!ls");
        view.update_in(cx, |view, window, cx| view.send(window, cx));
        assert_eq!(
            view.read_with(cx, |view, _| (view.quotes.len(), view.error.clone())),
            (1, Some("A ! command runs without quotes. Remove them, or take out the ! to send them to the agent.".to_owned()))
        );

        type_text(&view, cx, "Fix it");
        view.update_in(cx, |view, window, cx| view.send(window, cx));
        assert!(view.read_with(cx, |view, _| view.quotes.is_empty()), "the quotes went with the message");
        assert_eq!(composer_text(&view, cx), "");

        // No daemon answers here, so the send fails: the words and the cards come back as they were.
        cx.run_until_parked();
        assert_eq!(composer_text(&view, cx), "Fix it");
        let back = view.read_with(cx, |view, cx| view.quotes.iter().map(|q| (q.text.clone(), q.comment.read(cx).value().to_string())).collect::<Vec<_>>());
        assert_eq!(back, [("the cache is stale".to_owned(), "Why?".to_owned())]);
    }

    /// t-xmx7ziu9: a draft read late never replaces what the person already typed.
    #[gpui::test]
    fn a_late_draft_does_not_replace_new_typing(cx: &mut gpui::TestAppContext) {
        use gpui::AppContext as _;
        cx.update(gpui_base::init);
        let path = crate::conversation_draft::path("s-draft-late", "claude");
        crate::conversation_draft::keep(path, crate::conversation_draft::Draft { text: "old words".to_owned(), ..Default::default() });
        crate::conversation_draft::flush();
        crate::daemon::set_conversation("s-draft-late", "claude", json!({"view": "conversation", "agent": "claude", "status": "idle", "items": []}));
        let (pane, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| super::ConversationView::from_props(&json!({"session": "s-draft-late", "agent": "claude"}), window, cx));
            view.update(cx, |view, cx| view.composer.update(cx, |s, cx| s.set_value("new words", window, cx)));
            Pane(view)
        });
        cx.run_until_parked();
        let view = pane.read_with(cx, |p, _| p.0.clone());
        assert_eq!(composer_text(&view, cx), "new words");
    }

    /// t-aovpu2ah: in a message of several lines Up recalls only from the first line and Down only from the last.
    #[gpui::test]
    fn the_arrows_recall_only_from_the_first_or_last_line(cx: &mut gpui::TestAppContext) {
        let (view, cx) = command_view_with(cx, "s-history-lines", sent(&["earlier"]));
        type_text(&view, cx, "one\ntwo");
        assert!(!history_key(&view, cx, "up"), "Up on the last line moves the caret");
        assert_eq!(composer_text(&view, cx), "one\ntwo");
        view.update_in(cx, |view, _, cx| view.composer.update(cx, |s, cx| s.set_selected_range(1..1, cx)));
        assert!(!history_key(&view, cx, "down"), "Down on the first line moves the caret");
        assert!(history_key(&view, cx, "up"));
        assert_eq!(composer_text(&view, cx), "earlier");
        assert!(history_key(&view, cx, "down"));
        assert_eq!(composer_text(&view, cx), "one\ntwo", "the draft of two lines comes back whole");
    }

    /// t-aovpu2ah: while the command list is open the arrows are its own, and a recalled command does not open it.
    #[gpui::test]
    fn an_open_menu_keeps_the_arrows_and_a_recalled_command_opens_none(cx: &mut gpui::TestAppContext) {
        let (view, cx) = command_view_with(cx, "s-history-menu", sent(&["/clear", "hello"]));
        type_text(&view, cx, "/cl");
        assert!(menu_open(&view, cx));
        assert!(!history_key(&view, cx, "up"), "the open menu takes the arrow");
        assert_eq!(composer_text(&view, cx), "/cl");
        type_text(&view, cx, "");
        assert!(history_key(&view, cx, "up") && history_key(&view, cx, "up"));
        assert_eq!(composer_text(&view, cx), "/clear");
        assert!(!menu_open(&view, cx), "the recalled command opens no list");
        assert!(history_key(&view, cx, "down"), "so Down still walks the history");
        assert_eq!(composer_text(&view, cx), "hello");
    }

    /// t-aovpu2ah: sending a recalled message, edited or not, starts the next Up from the newest again.
    #[gpui::test]
    fn sending_ends_the_walk(cx: &mut gpui::TestAppContext) {
        let (view, cx) = command_view_with(cx, "s-history-send", sent(&["first", "second"]));
        assert!(history_key(&view, cx, "up") && history_key(&view, cx, "up"));
        assert!(view.read_with(cx, |view, _| view.history.browsing()));
        view.update_in(cx, |view, window, cx| view.send(window, cx));
        assert!(!view.read_with(cx, |view, _| view.history.browsing()));
        assert_eq!(composer_text(&view, cx), "");
    }

    fn question(text: &str, multi: bool) -> serde_json::Value {
        json!({"question": text, "header": "", "multiSelect": multi, "options": [{"label": format!("{text} A")}, {"label": format!("{text} B")}]})
    }

    fn key(view: &gpui::Entity<super::ConversationView>, cx: &mut gpui::VisualTestContext, key: &'static str) -> bool {
        let keystroke = gpui::Keystroke::parse(key).unwrap();
        let taken = view.update_in(cx, |view, window, cx| view.ask_key(&keystroke, window, cx));
        redraw(cx);
        taken
    }

    /// The open card's answers so far, or None while no card is drawn.
    fn answers(view: &gpui::Entity<super::ConversationView>, cx: &mut gpui::VisualTestContext) -> Option<std::collections::BTreeMap<String, Vec<String>>> {
        let card = view.read_with(cx, |view, _| view.questions.get("r1").cloned())?;
        Some(card.read_with(cx, |card, cx| card.answers(cx).merged()))
    }

    fn click(cx: &mut gpui::VisualTestContext, selector: &'static str) {
        let at = cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} shows")).center();
        cx.simulate_click(at, gpui::Modifiers::none());
        redraw(cx);
    }

    /// t-pngi1jnw: three questions show one at a time with a step row. Number keys pick, Enter goes on, Shift+Tab goes
    /// back, and the picks stay while the steps change.
    #[gpui::test]
    fn a_multi_question_ask_steps_through_its_questions_and_keeps_each_answer(cx: &mut gpui::TestAppContext) {
        let (view, cx) = ask_view(cx, "s-ask-steps-test", json!([question("Store", false), question("Window", false), question("Scope", true)]));
        assert!(cx.debug_bounds("question-steps-q1").is_some(), "a step row over the card");
        assert!(cx.debug_bounds("question-option-q1-0-0").is_some() && cx.debug_bounds("question-option-q1-1-0").is_none(), "only the first question shows");
        assert!(!key(&view, cx, "shift-tab"), "the first step has no step before it, so Shift+Tab keeps its mode key");

        assert!(key(&view, cx, "2"));
        assert!(key(&view, cx, "enter"));
        assert!(cx.debug_bounds("question-option-q1-1-0").is_some() && cx.debug_bounds("question-option-q1-0-0").is_none(), "Enter shows the second question");
        assert!(key(&view, cx, "1"));
        assert!(key(&view, cx, "shift-tab"));
        assert!(cx.debug_bounds("question-option-q1-0-0").is_some(), "Shift+Tab goes back");
        let kept = answers(&view, cx).expect("the card");
        assert_eq!(kept["Store"], ["Store B"]);
        assert_eq!(kept["Window"], ["Window A"], "the second answer stays while the first question shows");

        click(cx, "question-answer-q1");
        click(cx, "question-answer-q1");
        assert!(cx.debug_bounds("question-option-q1-2-0").is_some(), "Next twice reaches the last question");
        assert!(key(&view, cx, "1") && key(&view, cx, "2"), "a multi-select question takes several numbers");
        assert!(answers(&view, cx).is_some(), "nothing is sent before the last step");
    }

    /// t-v79racsn: a `ktrl ask` with three questions is one card that steps, not three cards, and holds every answer
    /// for the one `ask.answer` it sends.
    #[gpui::test]
    fn a_ktrl_ask_of_several_questions_is_one_card_that_steps(cx: &mut gpui::TestAppContext) {
        use crate::daemon;
        use gpui::AppContext as _;
        cx.update(gpui_base::init);
        let session = "s-ask-record-steps-test";
        daemon::set_conversation(session, "claude", json!({"view": "conversation", "agent": "pi", "status": "working", "items": [{"id": "u1", "kind": "user", "text": "Add limits"}]}));
        let asked = |id: &str, text: &str, multi: bool| json!({"id": id, "question": text, "multi": multi, "other": true, "options": [{"label": format!("{text} A")}, {"label": format!("{text} B")}]});
        daemon::apply_event_for_test(json!({"seq": 1, "machine": "local", "type": "ask.changed", "data": {
            "id": "ask-steps", "machine": "local", "session": session, "agent": "claude", "status": "pending",
            "created_at": "2026-12-13T18:00:00Z", "questions": [asked("q1", "Store", false), asked("q2", "Window", false), asked("q3", "Scope", true)]}}));
        let (pane, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| super::ConversationView::from_props(&json!({"session": session, "agent": "claude"}), window, cx));
            Pane(view)
        });
        let view = pane.read_with(cx, |p, _| p.0.clone());
        redraw(cx);
        assert!(cx.debug_bounds("question-steps-ask-steps").is_some(), "a step row: the ask has three questions");
        assert!(cx.debug_bounds("question-option-ask-steps-0-0").is_some() && cx.debug_bounds("question-option-ask-steps-1-0").is_none(), "only the first question shows");

        assert!(key(&view, cx, "2") && key(&view, cx, "enter"));
        assert!(cx.debug_bounds("question-option-ask-steps-1-0").is_some(), "Enter shows the second question");
        assert!(key(&view, cx, "1") && key(&view, cx, "enter"));
        assert!(key(&view, cx, "1") && key(&view, cx, "2"), "the third question takes several picks");
        let card = view.update(cx, |view, cx| view.asks.update(cx, |asks, cx| asks.first_card(cx))).expect("the ask's card");
        let kept = card.read_with(cx, |card, cx| card.answers(cx).merged());
        assert_eq!(kept.len(), 3, "one answer per question: {kept:?}");
        assert_eq!((kept["q1"].as_slice(), kept["q2"].as_slice()), (["Store B".to_owned()].as_slice(), ["Window A".to_owned()].as_slice()));
        assert_eq!(kept["q3"], ["Scope A", "Scope B"]);
    }

    /// t-y9ui3hw3: pi's `ktrl ask` showed in claude's conversation. Each agent's pane shows its own asks, pi's too.
    #[gpui::test]
    fn a_ktrl_ask_shows_in_the_pane_of_the_agent_that_asked_only(cx: &mut gpui::TestAppContext) {
        use crate::daemon;
        use gpui::AppContext as _;
        cx.update(gpui_base::init);
        let session = "s-ask-by-agent-test";
        daemon::apply_event_for_test(json!({"seq": 2, "machine": "local", "type": "ask.changed", "data": {
            "id": "ask-pi", "machine": "local", "session": session, "agent": "pi", "status": "pending",
            "questions": [{"id": "q1", "question": "Which repo?", "options": [{"label": "api"}, {"label": "web"}], "other": true}],
            "created_at": "2026-12-13T18:00:00Z"}}));
        let pane_of = |cx: &mut gpui::TestAppContext, props: serde_json::Value| {
            daemon::set_conversation(
                session,
                props["agent"].as_str().unwrap(),
                json!({"view": "conversation", "agent": "pi", "status": "idle", "items": [{"id": "u1", "kind": "user", "text": "Add limits"}]}),
            );
            let (_pane, cx) = cx.add_window_view(|window, cx| {
                let view = cx.new(|cx| super::ConversationView::from_props(&props, window, cx));
                Pane(view)
            });
            redraw(cx);
            cx.debug_bounds("question-option-ask-pi-0-0").is_some()
        };
        assert!(!pane_of(cx, json!({"session": session, "agent": "claude"})), "claude's pane does not show pi's ask");
        assert!(pane_of(cx, json!({"session": session, "agent": "pi"})), "pi's pane shows it");
    }

    /// t-pngi1jnw: Answer on the last step sends every question's answer at once.
    #[gpui::test]
    fn the_last_step_sends_every_answer_in_one_go(cx: &mut gpui::TestAppContext) {
        let (view, cx) = ask_view(cx, "s-ask-submit-test", json!([question("Store", false), question("Window", false), question("Scope", true)]));
        for keys in [["1", "enter"], ["2", "enter"]] {
            for k in keys {
                assert!(key(&view, cx, k));
            }
        }
        assert!(key(&view, cx, "1") && key(&view, cx, "2"));
        let sent = answers(&view, cx).expect("the card");
        assert_eq!(sent.len(), 3, "one answer per question: {sent:?}");
        assert_eq!(sent["Store"], ["Store A"]);
        assert_eq!(sent["Window"], ["Window B"]);
        assert_eq!(sent["Scope"], ["Scope A", "Scope B"]);
        assert!(key(&view, cx, "enter"));
        assert!(answers(&view, cx).unwrap_or_default().is_empty(), "the picks go with the answer; the test daemon still says asking, so the card starts over");
    }

    /// t-pngi1jnw: one question shows as before: no step row, no Back, and its button says Answer.
    #[gpui::test]
    fn a_single_question_ask_has_no_stepper(cx: &mut gpui::TestAppContext) {
        let (view, cx) = ask_view(cx, "s-ask-single-test", json!([question("Store", false)]));
        assert!(cx.debug_bounds("question-steps-q1").is_none(), "no step row for one question");
        assert!(cx.debug_bounds("question-back-q1").is_none(), "no Back for one question");
        assert!(cx.debug_bounds("question-option-q1-0-1").is_some());
        assert!(key(&view, cx, "2"));
        assert_eq!(answers(&view, cx).expect("the card")["Store"], ["Store B"]);
        assert!(key(&view, cx, "enter"));
        assert!(answers(&view, cx).unwrap_or_default().is_empty(), "Enter answers the one question");
    }

    /// The daemon takes empty answers as an answer, and a guest's empty answers decline.
    #[gpui::test]
    fn enter_with_nothing_picked_sends_nothing_and_keeps_the_card(cx: &mut gpui::TestAppContext) {
        let (view, cx) = ask_view(cx, "s-ask-empty-test", json!([question("Store", false)]));
        let card = |cx: &mut gpui::VisualTestContext| view.read_with(cx, |view, _| view.questions.get("r1").map(|card| card.entity_id()));
        let first = card(cx).expect("the card");
        assert!(key(&view, cx, "enter"));
        assert_eq!(card(cx), Some(first), "an answer sent would have taken the card away");

        let sent = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let seen = sent.clone();
        cx.update(|_, cx| {
            view.update(cx, |view, _| view.guest = Some("Priya".into()));
            cx.subscribe(&view, move |_, event: &super::ConversationViewEvent, _| {
                if let super::ConversationViewEvent::GuestAnswer { allow, answers, .. } = event {
                    seen.borrow_mut().push((*allow, answers.clone()));
                }
            })
            .detach();
        });
        assert!(key(&view, cx, "enter"));
        assert!(sent.borrow().is_empty(), "a guest's Enter declines nothing");
        assert!(key(&view, cx, "2") && key(&view, cx, "enter"));
        assert_eq!(sent.borrow().as_slice(), [(true, [("Store".to_owned(), vec!["Store B".to_owned()])].into())]);
    }

    /// t-uld14ueb: Skip question (S or the link) leaves the shown question out of the answers and goes on; the
    /// others keep their answers.
    #[gpui::test]
    fn skip_question_leaves_one_question_out_and_goes_on(cx: &mut gpui::TestAppContext) {
        let (view, cx) = ask_view(cx, "s-ask-skip-test", json!([question("Store", false), question("Window", false), question("Scope", true)]));
        assert!(cx.debug_bounds("question-skip-q1").is_some(), "a multi-question ask offers Skip question");
        assert!(key(&view, cx, "1"));
        assert!(key(&view, cx, "s"));
        assert!(cx.debug_bounds("question-option-q1-1-0").is_some(), "S goes to the next question");
        assert!(!answers(&view, cx).expect("the card").contains_key("Store"), "the skipped question's pick goes");
        assert!(key(&view, cx, "2") && key(&view, cx, "enter") && key(&view, cx, "1"));
        let sent = answers(&view, cx).expect("the card");
        assert_eq!(sent.keys().collect::<Vec<_>>(), ["Scope", "Window"], "no key for the skipped question: {sent:?}");
    }

    /// t-uld14ueb: one question has no Skip question (Decline covers it), and S is left to the composer.
    #[gpui::test]
    fn a_single_question_has_no_skip_question(cx: &mut gpui::TestAppContext) {
        let (view, cx) = ask_view(cx, "s-ask-noskip-test", json!([question("Store", false)]));
        assert!(cx.debug_bounds("question-skip-q1").is_none());
        assert!(!key(&view, cx, "s"));
    }

    /// t-uld14ueb: Decline answers none of the questions and the card goes; the agent's turn goes on. The old "Skip"
    /// button sent this, so its label said less than it did.
    #[gpui::test]
    fn decline_answers_none_of_the_questions(cx: &mut gpui::TestAppContext) {
        let (view, cx) = ask_view(cx, "s-ask-decline-test", json!([question("Store", false), question("Window", false)]));
        assert!(key(&view, cx, "1") && key(&view, cx, "enter"));
        click(cx, "question-decline-q1");
        assert!(answers(&view, cx).unwrap_or_default().is_empty(), "the card's picks go with the decline");
        let sent = super::decline_answer("r1");
        assert_eq!(sent["allow"], false);
        assert!(sent.get("answers").is_none(), "a decline carries no answers: {sent}");
        assert!(sent.get("mode").is_none(), "and never a mode, so it can't read as an interrupt: {sent}");
    }

    /// t-cnjj6smh: a long question wraps inside the card instead of running past its edge, and a long option
    /// description wraps instead of ending in an ellipsis. t-ssntsrcd: every description sits on its own line under the
    /// label, starting where the label starts, and an option with no description stays one list row.
    #[gpui::test]
    fn a_long_question_and_long_descriptions_wrap_inside_the_card(cx: &mut gpui::TestAppContext) {
        let long =
            "#2268's model editor puts a \"Counts toward pass/fail\" switch under every target. Mineral and vitamin rows also keep their own toggle, so a row can show two switches that disagree.";
        let description =
            "Replace both toggles with one per-row choice: Off / Show only / Graded. Existing models keep what they show today, and the editor explains the three choices once at the top.";
        let questions = json!([{"question": long, "header": "2268 UX", "multiSelect": false, "options": [{"label": "One control per row (Recommended)", "description": description}, {"label": "Short", "description": "Fits."}, {"label": "Bare"}]}]);
        let (_view, cx) = ask_view(cx, "s-ask-wrap-test", questions);
        let card = cx.debug_bounds("question-card-q1").expect("the card");
        let text = cx.debug_bounds("question-text-q1").expect("the question");
        assert!(text.right() <= card.right(), "the question stays inside the card: {text:?} in {card:?}");
        assert!(f32::from(text.size.height) > crate::ui::tokens::text::TITLE * 1.5, "and wraps onto more lines: {text:?}");

        let row = cx.debug_bounds("question-option-q1-0-0").expect("the long option");
        let described = cx.debug_bounds("question-option-text-q1-0-0").expect("its description");
        assert!(described.right() <= card.right() && f32::from(row.size.height) > crate::ui::tokens::size::LIST_ROW, "the description wraps in the card: {described:?} in {card:?}");
        let label = cx.debug_bounds("question-option-label-q1-0-0").expect("its label");
        assert!(described.top() >= label.bottom() && described.left() == label.left(), "the description sits under the label: {described:?} under {label:?}");
        let short_label = cx.debug_bounds("question-option-label-q1-0-1").expect("the short label");
        let short_text = cx.debug_bounds("question-option-text-q1-0-1").expect("the short description");
        assert!(short_text.top() >= short_label.bottom(), "a short description goes under its label too: {short_text:?} under {short_label:?}");
        let bare = cx.debug_bounds("question-option-q1-0-2").expect("the option with no description");
        assert_eq!(f32::from(bare.size.height), crate::ui::tokens::size::LIST_ROW, "an option with no description is one list row");
    }

    /// The answers and the field for one's own words are rows of one height, and the number after the last option goes to that field.
    #[gpui::test]
    fn options_are_list_rows_and_the_next_number_types_other(cx: &mut gpui::TestAppContext) {
        let (view, cx) = ask_view(cx, "s-ask-rows-test", json!([question("Store", false)]));
        let row = cx.debug_bounds("question-option-q1-0-0").expect("the first option row");
        assert_eq!(f32::from(row.size.height), crate::ui::tokens::size::LIST_ROW);
        let other = cx.debug_bounds("question-option-q1-0-2").expect("Other is the third numbered row");
        assert_eq!(other.size.height, row.size.height);
        assert!(key(&view, cx, "3"), "3 goes to Other");
        cx.simulate_input("a view");
        assert_eq!(answers(&view, cx).expect("the card")["Store"], ["a view"], "the Other field has the keyboard, and 3 picks no option");
    }

    /// t-faevrb1p: a long Bash output opened in full scrolls inside its card at `CARD_CAP`, so the card never takes the
    /// pane, and closed it shows its first lines with no scroll box.
    #[gpui::test]
    fn a_long_output_opened_in_full_scrolls_in_its_capped_card(cx: &mut gpui::TestAppContext) {
        use crate::daemon;
        use gpui::AppContext as _;
        cx.update(gpui_base::init);
        let session = "s-cap-output-test";
        let output = (1..=300).map(|n| format!("line {n}")).collect::<Vec<_>>().join("\n");
        let bash = json!({"id": "b1", "kind": "tool", "tool": {"name": "Bash", "kind": "shell", "status": "done", "input": {"command": "cargo test"}, "output": output}});
        daemon::set_conversation(session, "claude", json!({"view": "conversation", "agent": "claude", "status": "idle", "items": [{"id": "u1", "kind": "user", "text": "Run it"}, bash]}));
        let (pane, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| super::ConversationView::from_props(&json!({"session": session, "agent": "claude"}), window, cx));
            Pane(view)
        });
        let view = pane.read_with(cx, |p, _| p.0.clone());
        open_card(&view, cx, "b1", "b1");
        assert!(cx.debug_bounds("conversation-cap-b1-out").is_none(), "the first lines show without a scroll box");

        open_card(&view, cx, "b1", "b1\u{0}all");
        let card = cx.debug_bounds("conversation-cap-b1-out").expect("the whole output in its capped box");
        assert!(f32::from(card.size.height) <= super::CARD_CAP + 0.5, "the card stops at the cap: {card:?}");
        let scrolls = view.read_with(cx, |view, _| view.scroll("b1\u{0}all").max_offset().y);
        assert!(scrolls > gpui::px(0.0), "the rest of the output scrolls in the card");
    }

    /// t-faevrb1p: a new file's card shows its first lines, and "Show all" opens the rest in a box capped at `CARD_CAP`.
    #[gpui::test]
    fn a_long_diff_opened_in_full_scrolls_in_its_capped_card(cx: &mut gpui::TestAppContext) {
        use crate::daemon;
        use gpui::AppContext as _;
        cx.update(gpui_base::init);
        let session = "s-cap-diff-test";
        let content = (1..=200).map(|n| format!("let v{n} = {n};")).collect::<Vec<_>>().join("\n");
        let write = json!({"id": "w1", "kind": "tool", "tool": {"name": "Write", "kind": "write", "status": "done", "input": {"file_path": "src/big.rs", "content": content}}});
        daemon::set_conversation(session, "claude", json!({"view": "conversation", "agent": "claude", "status": "idle", "items": [{"id": "u1", "kind": "user", "text": "Write it"}, write]}));
        let (pane, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| super::ConversationView::from_props(&json!({"session": session, "agent": "claude"}), window, cx));
            Pane(view)
        });
        let view = pane.read_with(cx, |p, _| p.0.clone());
        open_card(&view, cx, "w1", "w1");
        assert!(cx.debug_bounds("conversation-diff-all-w1").is_some(), "a clipped diff offers Show all");
        assert!(cx.debug_bounds("conversation-cap-w1\u{0}diff").is_none(), "the preview has no scroll box");

        open_card(&view, cx, "w1", "w1\u{0}diff");
        let card = cx.debug_bounds("conversation-cap-w1\u{0}diff").expect("the whole diff in its capped box");
        assert!(f32::from(card.size.height) <= super::CARD_CAP + 0.5, "the card stops at the cap: {card:?}");
        let scrolls = view.read_with(cx, |view, _| view.scroll("w1\u{0}diff").max_offset().y);
        assert!(scrolls > gpui::px(0.0), "the rest of the file scrolls in the card");
    }
}
