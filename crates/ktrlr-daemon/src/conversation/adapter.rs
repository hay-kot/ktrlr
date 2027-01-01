//! What differs between the agent CLIs, behind two traits: `AgentAdapter` holds an agent's static behaviour (its
//! command-line grammar and how a process starts), `Fold` one running process's protocol state.

use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::Arc;

use ::workspaces::driver::{self, Conversation, Driver};
use ktrlr_proto::RpcError;
use serde_json::Value;

use super::attachments::Attachments;
use super::on_record::OnRecord;
use super::pi::transcript;
use super::store::TranscriptStore;
use super::{Agent, ModelNews, Settings, Signal, Slot, Transcript};
use crate::Inner;
use ktrlr_ops::agent::conversation::{CommandChoice, Item, ItemKind, ModeInfo, Steer, SubagentStatus, TodoStatus, TodoStep, ToolCall, ToolKind, ToolStatus};

/// A share guest's answer, as the daemon passes it to the agent's fold: `answers` only with an allow of a question tool, and typed text already
/// carries its author where the model reads it.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct GuestAnswer {
    pub(crate) allow: bool,
    pub(crate) answers: Option<BTreeMap<String, Vec<String>>>,
    pub(crate) message: Option<String>,
}

/// Why a guest may not answer an ask of an agent that keeps them all for the host.
pub(crate) const HOST_ANSWERS: &str = "Only the host can answer this agent";

/// An agent CLI's side of the conversation view that needs no running process. An agent that lacks a feature keeps
/// the default, which says so (pi has no modes).
pub(crate) trait AgentAdapter: Sync {
    /// The program's name, as a session's command and the views name it.
    fn name(&self) -> &'static str;

    /// What the tool `name` does, as ktrlr groups tools for display. Case does not matter. None for a tool it does
    /// not group.
    fn tool_kind(&self, name: &str) -> Option<ToolKind>;

    /// The todo list a call of the tool `name` with `input` carries.
    fn todos(&self, _name: &str, _input: &Value) -> Vec<TodoStep> {
        Vec::new()
    }

    /// Commands only the agent's own terminal runs, by name and description: `/` lists them with kind `terminal`, and
    /// picking one switches to the terminal and sends it there.
    fn terminal_commands(&self) -> &'static [(&'static str, &'static str)] {
        &[]
    }

    /// Whether `sessions::input::read` knows the input box the program draws in its terminal.
    fn has_readable_box(&self) -> bool {
        false
    }

    /// The permission modes `conversation.mode` offers, as a client shows them. Empty for an agent with none, or one
    /// that names its own at run time (ACP).
    fn mode_info(&self) -> Vec<ModeInfo> {
        Vec::new()
    }

    /// `line` (the agent's command, or a chat's agent line) set to start in `mode`.
    fn with_mode(&self, line: &str, _mode: Option<&str>, _structured: bool) -> String {
        line.to_owned()
    }

    /// `line` with its model and effort flags set to the given values.
    fn with_choice(&self, line: &str, model: Option<&str>, effort: Option<&str>) -> String;

    /// `line` set to start with the session's mode, model and effort.
    fn with_settings(&self, line: &str, settings: &Settings, structured: bool) -> String {
        self.with_mode(&self.with_choice(line, settings.model, settings.effort), settings.mode, structured)
    }

    /// The model and effort a command line's flags name.
    fn command_choice(&self, command: &str) -> (Option<String>, Option<String>);

    /// The permission mode a command line's flags name.
    fn command_mode(&self, _command: &str) -> Option<String> {
        None
    }

    /// The words of `line` and which of them carry a continue, resume or session flag, the agent's own conversation
    /// selector. Words after `--` and values of other options are never flags.
    fn resume_words(&self, line: &str) -> (Vec<Range<usize>>, Vec<bool>) {
        self.driver().unwrap_or_else(driver::plain).selector_words(line)
    }

    /// The agent's driver: its command line as data. None for an agent that has none yet (the ACP agents).
    fn driver(&self) -> Option<&'static Driver> {
        driver::built_in(self.name())
    }

    /// `line` set to run in the agent's terminal on the conversation `id`.
    fn terminal_line(&self, line: &str, id: &str) -> String {
        super::built_line(self.driver().unwrap_or_else(driver::plain), line, Conversation::Resume(id), &[])
    }

    /// The line that starts a new conversation under `id` chosen up front, for the agents that take one.
    fn fresh_line(&self, _line: &str, _id: &str) -> Option<String> {
        None
    }

    /// Whether the agent names its own conversation id, so the id a session holds is only the agent's once its
    /// transcript exists.
    fn names_own_thread(&self) -> bool {
        false
    }

    /// Whether a message carries an image's bytes, not its path.
    fn takes_image_bytes(&self) -> bool {
        false
    }

    /// Whether the person's message `text` is a command that makes the agent leave its conversation for a new one, by the agent's own
    /// list of its `commands`. A list that does not say, such as an empty one, counts as yes: a share must not go on by mistake.
    fn leaves_conversation(&self, _text: &str, _commands: &[CommandChoice]) -> bool {
        false
    }

    /// Whether the agent can leave its conversation for a new one by itself, with no command of the person's, during a turn that runs in
    /// permission mode `mode`.
    fn leaves_by_itself_in(&self, _mode: Option<&str>) -> bool {
        false
    }

    /// Whether a running process takes a new permission mode over its protocol. Otherwise the mode needs a new one.
    fn sets_mode_live(&self) -> bool {
        false
    }

    /// The agent's own mode that never asks, which a share's Skip all permissions switches it to. None: a share has no Skip for it.
    fn skip_mode(&self) -> Option<&'static str> {
        None
    }

    /// Whether the answer to a permission request can carry a new mode to the agent. When it cannot and the agent `sets_mode_live`, the
    /// mode goes to it as its own request after the answer.
    fn takes_mode_with_answer(&self) -> bool {
        self.sets_mode_live()
    }

    /// Whether a running process takes a new effort only at launch.
    fn effort_needs_restart(&self) -> bool {
        false
    }

    /// The agent's conversation files, under the config folder `inner`'s options name, else the one the agent's own
    /// environment names. None when neither is known: callers then keep the answer that does not need a transcript.
    fn store(&self, inner: &Inner) -> Option<Box<dyn TranscriptStore>>;

    /// Whether the agent's own process brings back the earlier turns when it resumes (codex's `thread/resume`): the
    /// view then loads by starting it, and only a read without the view asks for them on its own.
    fn history_from_process(&self) -> bool {
        false
    }

    /// Whether the agent writes a `timestamp` in its records. A replay of a record without one takes the time the daemon
    /// noted for it. Only an agent that does not date its records falls back to the log's last write: see `ReplayClock`.
    fn dates_records(&self) -> bool {
        false
    }

    /// Whether `read_history` can read the earlier turns without the agent's process. Without it the view has them
    /// only once the process replays them, and a read says it is not complete.
    fn reads_history(&self) -> bool {
        true
    }

    /// The earlier turns of `slot`'s conversation, read without starting the session's agent. Empty while the
    /// session holds no conversation the agent has kept.
    fn read_history(&self, inner: &Arc<Inner>, slot: &Slot) -> Result<Transcript, String>;

    /// The turns of `slot`'s conversation as its transcript file holds them, for a read that must not start the
    /// agent's process (`session.switch`). The same as `read_history` for an agent that reads its history from a
    /// file; codex's `read_history` asks its process instead.
    fn read_file_history(&self, inner: &Arc<Inner>, slot: &Slot) -> Result<Transcript, String> {
        self.read_history(inner, slot)
    }

    /// Reads the transcript of a subagent of the conversation, one that `source` leads to. `at_work`: it can still write.
    fn read_subagent(&self, _inner: &Inner, _slot: &Slot, _source: &transcript::Source, _at_work: bool, _limit: usize) -> Result<transcript::Read, transcript::Refusal> {
        Err(transcript::Refusal::NotThere)
    }

    /// Whether `write_history` works: the agent keeps its conversation in a file ktrlr can write.
    fn writes_history(&self) -> bool {
        false
    }

    /// Writes `items` as a new conversation of the agent under the working folder `cwd`, in the agent's own
    /// transcript format, and answers the id it resumes by. The conversation is the items' text and tool calls with
    /// their results; thinking, notices and harness events are left out. `source` is the agent the items came from,
    /// for the labels a writer puts on carried messages. The file lands whole or not at all.
    fn write_history(&self, _inner: &Arc<Inner>, _items: &[Item], _cwd: &std::path::Path, _source: Agent) -> Result<String, String> {
        Err(format!("{} has no transcript writer", self.name()))
    }

    /// The line that runs the agent once, with no terminal and no tools, to answer `prompt` as text on stdout from
    /// conversation `id`'s history, for a handoff summary. `line` is the session's own command, `file` the
    /// conversation's transcript when known, and `scratch` an empty folder the run may write in and that goes after
    /// it. The run must not write to the transcript: the agent can still run in its terminal and write there itself.
    /// None for an agent with no such run: the handoff then sends a digest the daemon builds.
    fn summary_line(&self, _line: &str, _id: &str, _prompt: &str, _file: Option<&std::path::Path>, _scratch: &std::path::Path) -> Option<String> {
        None
    }

    /// Whether the agent's structured process runs hosted (`host`), so it outlives the daemon. Without it the agent
    /// is the daemon's child and ends with it.
    fn runs_hosted(&self) -> bool {
        false
    }

    /// A fresh fold for `slot`'s hosted process that ran on while the daemon restarted. The replay of what the process
    /// said and what the earlier daemon sent it (`Fold::replay_sent`) brings it to where that daemon's fold was.
    fn reattach_fold(&self, _inner: &Arc<Inner>, _slot: &Slot, _settings: &Settings) -> Result<Box<dyn Fold>, RpcError> {
        Err(RpcError::new(ktrlr_proto::ErrorKind::Invalid, format!("{} does not run hosted", self.name())))
    }

    /// The earlier turns as the first `len` bytes of the slot's transcript hold them: the transcript as it was when a
    /// hosted process started, whose own records the reattach replays, so no turn shows twice.
    fn read_history_prefix(&self, _inner: &Arc<Inner>, _slot: &Slot, _len: u64) -> Result<Transcript, String> {
        Err(format!("{} cannot read part of a transcript", self.name()))
    }

    /// The command line that starts the structured process for `slot`, and the fold for its protocol. Holds on to
    /// the conversation id for the agents that pick it up front.
    fn launch(&self, inner: &Arc<Inner>, slot: &Slot, settings: &Settings) -> Result<(String, Box<dyn Fold>), RpcError>;
}

/// One process's side of its CLI's protocol: folds what it says into items and writes what we say.
pub(crate) trait Fold: Send {
    /// The records that open the conversation.
    fn start(&mut self) -> Vec<Value>;

    /// Applies one record. Answers the ids of the items it changed, what the runtime has to do, and the records to
    /// send back.
    fn apply(&mut self, items: &mut Transcript, record: &Value) -> (Vec<String>, Signal, Vec<Value>);

    /// How many messages wait in the fold because the agent is not ready for them: `send` answered no records for them,
    /// and a later `apply` or `caught_up` does.
    fn held_messages(&self) -> usize {
        0
    }

    /// Forgets the messages it holds until the agent is ready, for a stop. False when it holds none, or cannot forget them.
    fn drop_held(&mut self) -> bool {
        false
    }

    /// Forgets the messages the agent had and refused, which wait for another turn, for a stop or the end of a replay. Answers them as `message_text` does.
    fn take_refused(&mut self) -> Vec<String> {
        Vec::new()
    }

    /// As `take_refused`, for a process that ends: also the ones that wait for what else the agent answers, and
    /// the ones it queued and did not read.
    fn take_refused_at_end(&mut self) -> Vec<String> {
        self.take_refused()
    }

    /// The item ids of the person's messages that the agent never started, for a process that ends, from an agent that says so.
    fn take_unstarted(&mut self) -> Vec<String> {
        Vec::new()
    }

    /// Replays that an earlier daemon sent `record` by itself, not for the person: a message the agent had refused went out again.
    fn went_again(&mut self, _record: &Value) {}

    /// Forgets all but the first of the ones it holds, for an agent that takes one prompt at a time.
    fn keep_first_held(&mut self) {}

    /// Whether `record` answers one of ours, which shows that the agent reads its input. What it says unasked while it
    /// starts does not. This is JSON-RPC's shape.
    fn is_reply(&self, record: &Value) -> bool {
        record.get("method").is_none() && record.get("id").is_some()
    }

    /// What a message sent while a turn runs does: reaches the turn at the agent's next safe step, or waits for the turn to end.
    fn steer(&self) -> Steer;

    /// The records that send the person's text.
    fn send(&mut self, text: &str, attachments: &Attachments) -> Vec<Value>;

    /// Puts the item id `id` of the person's message in `record`, one of `send`'s, for an agent that says later which messages a turn took in
    /// (`ModelNews::answered`).
    fn name_message(&self, _record: &mut Value, _id: &str) {}

    /// The person's text in `record`, one of `send`'s, as the agent got it. Only from an agent that hands back the messages it has
    /// not read when it is stopped (`ModelNews::handed_back`, `ModelNews::dropped`).
    fn message_text(&self, _record: &Value) -> Option<String> {
        None
    }

    /// The record that answers the approval `request`. `held` is what `held_for` kept for it. `mode` is a permission mode
    /// the agent takes with the allow; only an agent that `takes_mode_with_answer` is given one.
    fn answer(&self, request: &str, held: &Value, allow: bool, message: Option<&str>, answers: Option<&BTreeMap<String, Vec<String>>>, mode: Option<&str>) -> Value;

    /// The record for a share guest's answer to the held request `request` of tool call `tool`, or why a guest may not give it, in words for the
    /// guest. Never a mode, a permission update or a standing rule, and allow comes only from `answer.allow`. The answers are already checked
    /// against the question's options (`answer::check_picks`). An agent that does not say keeps every ask for the host.
    fn guest_answer(&self, _request: &str, _held: &Value, _tool: &ToolCall, _answer: &GuestAnswer) -> Result<Value, &'static str> {
        Err(HOST_ANSWERS)
    }

    /// Whether typed text in an answer reaches the agent as a value its code reads (pi's dialogs) rather than as words the model reads. Words
    /// a guest typed carry its name as an approved message does; a value stays as typed.
    fn answer_text_is_data(&self) -> bool {
        false
    }

    /// The records that interrupt the running turn; none when there is nothing to interrupt. Not asked for during a replay, whose end
    /// tells what runs: then before `caught_up`.
    fn interrupt(&mut self) -> Vec<Value>;

    /// The records of an interrupt the fold still holds back, for when what it waits for does not come.
    fn release_interrupt(&mut self) -> Vec<Value> {
        Vec::new()
    }

    /// The records that stop the background task that the call `call` started. None when that was asked already and the task has not ended
    /// yet. Fails with the reason when it cannot be stopped.
    fn stop_task(&mut self, _items: &Transcript, _call: &str) -> Result<Vec<Value>, String> {
        Err("This agent has no way to stop a background shell.".to_owned())
    }

    /// Whether `stop_subagents` can stop the subagent `child` of the call `call`, else why not, in words for the person.
    fn can_stop_subagent(&self, _items: &Transcript, _call: &str, _child: &str) -> Result<(), String> {
        Err(NO_SUBAGENT_STOP.to_owned())
    }

    /// The records that stop the subagent `child` of the call `call`, or without one every open subagent of it. None when that was asked
    /// already and the subagent has not ended yet. Fails with the reason when it cannot be stopped.
    fn stop_subagents(&mut self, _items: &Transcript, _call: &str, _child: Option<&str>) -> Result<Vec<Value>, String> {
        Err(NO_SUBAGENT_STOP.to_owned())
    }

    /// An earlier daemon had this process open a new conversation, so the one the agent's row names by now is not one to resume. Before the
    /// replay, which can have the answer that asks for a resume first. A resume that daemon asked for as well comes back with its note.
    fn opened_new(&mut self) {}

    /// The records to send once a replay of what the process said has ended, for what a replay cannot bring back.
    fn caught_up(&mut self) -> Vec<Value> {
        Vec::new()
    }

    /// What the agent does between its steps, for the live line: it waits to try a failed model call again, or compacts. It
    /// stands in for the step that runs. None the rest of the time.
    fn doing(&self) -> Option<&str> {
        None
    }

    /// What the agent said about its models since the last call.
    fn take_news(&mut self) -> ModelNews;

    /// The settings the agent has on record, when they changed since the last call. Only for an agent that opens its conversation with what
    /// its terminal left there.
    fn take_on_record(&mut self) -> Option<OnRecord> {
        None
    }

    /// The records that switch the running agent to `model` and `effort`, for the agents that take them at once.
    fn choose(&mut self, model: Option<&str>, effort: Option<&str>) -> Vec<Value>;

    /// What an answer to `request` needs later, kept when the tool asks.
    fn held_for(&self, request: &str, tool_input: Value) -> Value;

    /// How long the agent waits for an answer to what `held` was kept for, when it goes on without one after a while.
    fn waits_for_ms(&self, _held: &Value) -> Option<u64> {
        None
    }

    /// `request` no longer waits: it was answered, or its time passed.
    fn closed(&mut self, _request: &str) {}

    /// The records that ask the running agent to switch to permission `mode`, for the agents that take it at once.
    fn set_mode(&mut self, _mode: &str) -> Vec<Value> {
        Vec::new()
    }

    /// Whether the agent still waits on the questions that are open when a turn ends. Most agents drop theirs with the turn.
    fn questions_outlive_turns(&self) -> bool {
        false
    }

    /// Whether `record`, an answer an earlier daemon sent to a question, declined or cancelled it.
    fn refused(&self, _record: &Value) -> bool {
        false
    }

    /// A record an earlier daemon sent this process, replayed in its place among what the process said: the fold takes
    /// back what the record set up, such as a request whose reply it waits for. Answers the approval request the record
    /// answered, so the replay does not leave it open.
    fn replay_sent(&mut self, _record: &Value) -> Option<String> {
        None
    }

    /// Whether the fold holds nothing open between turns (no turn, hook, background task or dialog), so a fresh fold
    /// that reads the log only from here on folds it the same way. Only such an agent's replay can start mid-log
    /// (`host::Link::compact`); codex and ACP keep their thread and request ids in the fold, so theirs never does.
    fn at_rest(&self) -> bool {
        false
    }

    /// Whether the agent's own record of the conversation is still to come, or on its way in. It replaces what the daemon shows, and what
    /// the person sent and ran meanwhile is not in it.
    fn loads_history(&self) -> bool {
        false
    }

    /// What the view held before the agent's own record of the conversation began to replace it, when that record did not come in whole.
    /// Asked once the process ends.
    fn take_unloaded(&mut self) -> Option<Transcript> {
        None
    }

    /// Whether the agent's first record, whatever it is, shows it is up. codex is ready only once it names its thread.
    fn ready_on_record(&self) -> bool {
        true
    }

    /// Whether a Stop hook the agent started still runs, so ending its process would end the hook.
    fn stop_hook_running(&self) -> bool {
        false
    }
}

/// Where a reattached fold's JSON-RPC request ids start (codex, ACP): past any id an earlier fold of the same process
/// can have used, as each fold counts from 1, or from this point of an earlier reattach. Milliseconds since the epoch,
/// times 1000, stay below 2^53, so any JSON reader keeps them exact.
pub(super) fn reattach_ids() -> u64 {
    let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(0));
    ms.saturating_mul(1000).max(1)
}

const NO_SUBAGENT_STOP: &str = "This agent has no way to stop one subagent.";

/// How much of a tool's output an item keeps.
pub(super) const MAX_OUTPUT: usize = 16 * 1024;

/// `text` cut to at most `max` bytes on a character boundary, with a note of what was left out.
pub(super) fn clip(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_owned();
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n... ({} more bytes)", &text[..end], text.len() - end)
}

/// The steps of a todo list in claude's TodoWrite shape (`{"todos": [{"content", "status"}]}`), which the folds of
/// other agents write their plans in too.
pub(super) fn todo_steps(input: &Value) -> Vec<TodoStep> {
    let steps = input["todos"].as_array().map(Vec::as_slice).unwrap_or_default();
    steps
        .iter()
        .map(|step| TodoStep {
            text: step["content"].as_str().unwrap_or_default().to_owned(),
            status: match step["status"].as_str() {
                Some("completed") => TodoStatus::Completed,
                Some("in_progress") => TodoStatus::InProgress,
                _ => TodoStatus::Pending,
            },
        })
        .collect()
}

/// An empty item of `kind`: the starting point every fold fills in with struct update syntax.
pub(super) fn item(id: impl Into<String>, kind: ItemKind) -> Item {
    Item { id: id.into(), kind, text: String::new(), tool: None, streaming: false, started_at: None, ended_at: None, event: None, images: Vec::new(), parent: None, not_sent: None, from: None }
}

/// Sets the kind and the todo list of `item`'s tool call from the agent's own tool names and input. Run wherever a
/// fold or a history load has built or changed an item, so the fold code needs neither.
pub(super) fn set_tool_kind(adapter: &dyn AgentAdapter, item: &mut Item) {
    if let Some(tool) = item.tool.as_mut() {
        tool.kind = if tool.subagents.is_empty() { adapter.tool_kind(&tool.name) } else { Some(ToolKind::Agent) };
        tool.todos = adapter.todos(&tool.name, &tool.input);
    }
}

/// An item from a loaded history is finished: nothing in it streams or waits any more, so no tool stays running or
/// asking, and no approval request outlives the process that held it.
///
/// Not a `!command`: the daemon runs it, whatever process the agent has, and ends its row itself.
pub(super) fn settle(item: &mut Item) {
    if item.id.starts_with(super::shell::ROW) {
        return;
    }
    item.streaming = false;
    let Some(tool) = item.tool.as_mut() else { return };
    lose_subagents(tool);
    if matches!(tool.status, ToolStatus::Running | ToolStatus::Asking) {
        tool.status = ToolStatus::Done;
        tool.request = None;
    }
}

/// Ends the subagents of `tool` that still run, when nothing is left that could say how they did.
pub(super) fn lose_subagents(tool: &mut ToolCall) {
    for child in tool.subagents.iter_mut().filter(|child| child.status.open()) {
        child.status = SubagentStatus::Lost;
    }
}

/// The conversation id of `slot`'s agent, made and kept on its row when it has none. The flag says it was held already.
pub(super) fn held_id(inner: &Arc<Inner>, slot: &Slot) -> Result<(String, bool), RpcError> {
    match slot.conversation() {
        Some(id) => Ok((id.to_owned(), true)),
        None => {
            let id = sessions::new_uuid();
            let kept = id.clone();
            crate::agent_rows::change(inner, &slot.key.session, &slot.key.agent, move |row| row.conversation = Some(kept))?;
            Ok((id, false))
        }
    }
}

/// The structured line of an agent that takes its conversation id on the command line (claude, pi): the session's
/// own command for a coding session, the workspace's agent line for a chat. `build` makes the line from the
/// command with the settings applied, the id and whether the conversation exists already.
pub(super) fn structured_line(
    adapter: &dyn AgentAdapter,
    inner: &Arc<Inner>,
    slot: &Slot,
    settings: &Settings,
    id: &str,
    resume: bool,
    flags: &str,
    build: fn(&str, &str, bool) -> String,
) -> Result<String, RpcError> {
    let (session, command) = (&slot.session, slot.command.as_str());
    Ok(match session.kind {
        sessions::Kind::Code => build(&adapter.with_settings(&crate::agent_sessions::wired(inner, slot.identity.as_ref(), command), settings, true), id, resume),
        sessions::Kind::Chat => match crate::chats::agent_line(inner, session, &slot.agent, id, resume)? {
            (line, true) => super::built_line(adapter.driver().unwrap_or_else(driver::plain), &adapter.with_settings(&line, settings, true), Conversation::Unset, &super::words(flags)),
            (line, false) => build(&adapter.with_settings(&line, settings, true), id, resume),
        },
    })
}

/// One row of an agent's mode table: word, label, hint, whether Shift+Tab cycles to it, whether it is risky.
pub(crate) type ModeRow = (&'static str, &'static str, &'static str, bool, bool);

/// `mode` as `table` describes it. A word the table lacks shows as itself with no hint, so a mode a newer agent
/// adds still appears in a client.
pub(crate) fn describe_mode(table: &[ModeRow], mode: &str) -> ModeInfo {
    match table.iter().find(|row| row.0 == mode) {
        Some(&(_, label, hint, cycles, risky)) => ModeInfo { value: mode.into(), label: label.into(), hint: hint.into(), cycles, risky },
        None => ModeInfo { value: mode.into(), label: mode.into(), hint: String::new(), cycles: false, risky: false },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversation::Agent;
    use ktrlr_ops::agent::conversation::Subagent;

    fn settings() -> Settings<'static> {
        Settings { mode: Some("plan"), model: Some("m-1"), effort: Some("high") }
    }

    #[test]
    fn settling_a_loaded_item_ends_its_stream_and_clears_a_question_nobody_can_answer() {
        let mut asking = Item { streaming: true, tool: Some(ToolCall { status: ToolStatus::Asking, request: Some("r1".into()), ..ToolCall::default() }), ..item("t", ItemKind::Tool) };
        settle(&mut asking);
        let tool = asking.tool.as_ref().unwrap();
        assert_eq!((asking.streaming, tool.status, tool.request.as_deref()), (false, ToolStatus::Done, None));
        let mut failed = Item { tool: Some(ToolCall { status: ToolStatus::Failed, ..ToolCall::default() }), ..item("f", ItemKind::Tool) };
        settle(&mut failed);
        assert_eq!(failed.tool.unwrap().status, ToolStatus::Failed);
    }

    #[test]
    fn a_call_with_subagents_is_an_agent_call_whatever_its_tool_is_called() {
        let mut call = Item { tool: Some(ToolCall { name: "delegate".into(), ..ToolCall::default() }), ..item("t", ItemKind::Tool) };
        set_tool_kind(Agent::Pi.adapter(), &mut call);
        assert_eq!(call.tool.as_ref().unwrap().kind, None);
        call.tool.as_mut().unwrap().subagents = vec![Subagent::default()];
        set_tool_kind(Agent::Pi.adapter(), &mut call);
        assert_eq!(call.tool.as_ref().unwrap().kind, Some(ToolKind::Agent));
    }

    #[test]
    fn no_subagent_of_a_loaded_call_still_runs() {
        let child = |status| Subagent { status, ..Subagent::default() };
        let subagents = vec![child(SubagentStatus::Running), child(SubagentStatus::Queued), child(SubagentStatus::Failed)];
        let mut call = Item { tool: Some(ToolCall { subagents, status: ToolStatus::Done, ..ToolCall::default() }), ..item("t", ItemKind::Tool) };
        settle(&mut call);
        let ended: Vec<_> = call.tool.unwrap().subagents.iter().map(|s| s.status).collect();
        assert_eq!(ended, [SubagentStatus::Lost, SubagentStatus::Lost, SubagentStatus::Failed]);
    }

    #[test]
    fn each_adapter_names_its_modes() {
        let modes = |agent: Agent| agent.adapter().mode_info().into_iter().map(|m| m.value).collect::<Vec<_>>();
        assert_eq!(modes(Agent::Claude), ["default", "acceptEdits", "plan", "auto", "dontAsk", "bypassPermissions"]);
        assert_eq!(modes(Agent::Codex), ["read-only", "auto", "full-access"]);
        assert!(modes(Agent::Pi).is_empty());
    }

    #[test]
    fn settings_set_model_effort_and_mode_in_each_agents_flags() {
        assert_eq!(Agent::Claude.adapter().with_settings("claude", &settings(), false), "claude --model m-1 --effort high --permission-mode plan");
        assert_eq!(
            Agent::Codex.adapter().with_settings("codex", &Settings { mode: Some("auto"), ..settings() }, false),
            "codex --model m-1 -c model_reasoning_effort=high --ask-for-approval on-request --sandbox workspace-write"
        );
        // pi has no permission system, so its mode is left out.
        assert_eq!(Agent::Pi.adapter().with_settings("pi", &settings(), false), "pi --model m-1 --thinking high");
    }

    #[test]
    fn an_adapter_reads_back_what_its_settings_wrote() {
        for (agent, command) in [(Agent::Claude, "claude"), (Agent::Codex, "codex"), (Agent::Pi, "pi")] {
            let line = agent.adapter().with_settings(command, &Settings { mode: None, ..settings() }, false);
            assert_eq!(agent.adapter().command_choice(&line), (Some("m-1".to_owned()), Some("high".to_owned())), "{line}");
        }
        assert_eq!(Agent::Pi.adapter().command_mode("pi --model x"), None);
    }

    #[test]
    fn pi_drops_its_conversation_flags_and_their_values_only() {
        let line = "pi --continue --session abc --model x --session-id=1 --resume -p hi";
        assert_eq!(super::super::resume_flags_in(line, "pi"), ["--continue", "--session", "abc", "--session-id=1", "--resume"]);
        assert_eq!(super::super::resume_flags_in("pi --model --continue", "pi"), Vec::<String>::new());
        assert_eq!(driver::built_in("pi").unwrap().without_selectors(line), "pi --model x -p hi");
    }

    #[test]
    fn only_claude_and_pi_start_a_conversation_under_an_id_up_front() {
        assert_eq!(Agent::Claude.adapter().fresh_line("claude --resume x", "i-1").as_deref(), Some("claude --session-id i-1"));
        assert_eq!(Agent::Pi.adapter().fresh_line("pi", "i-1").as_deref(), Some("pi --session-id i-1"));
        assert_eq!(Agent::Codex.adapter().fresh_line("codex", "i-1"), None);
    }

    #[test]
    fn each_agent_groups_its_tool_names_as_the_app_displays_them() {
        use ktrlr_ops::agent::conversation::ToolKind::{Edit, Glob, Grep, Read, Shell, Skill, Todo, Web, Write};
        let table = [
            (
                Agent::Claude,
                vec![
                    ("Bash", Shell),
                    ("Read", Read),
                    ("Write", Write),
                    ("Edit", Edit),
                    ("MultiEdit", Edit),
                    ("Grep", Grep),
                    ("Glob", Glob),
                    ("WebFetch", Web),
                    ("WebSearch", Web),
                    ("TodoWrite", Todo),
                    ("Task", ToolKind::Agent),
                    ("Agent", ToolKind::Agent),
                    ("Skill", Skill),
                ],
            ),
            (Agent::Codex, vec![("Shell", Shell), ("commandExecution", Shell), ("exec_command", Shell), ("local_shell", Shell), ("read_file", Read), ("Edit", Edit), ("WebSearch", Web)]),
            (Agent::Pi, vec![("bash", Shell), ("read", Read), ("write", Write), ("edit", Edit), ("grep", Grep), ("glob", Glob), ("find", Glob), ("ls", Glob)]),
        ];
        for (agent, names) in table {
            for (name, kind) in names {
                assert_eq!(agent.adapter().tool_kind(name), Some(kind), "{} {name}", agent.as_str());
                assert_eq!(agent.adapter().tool_kind(&name.to_ascii_uppercase()), Some(kind), "case: {name}");
            }
            assert_eq!(agent.adapter().tool_kind("mcp__fs__read"), None);
            assert_eq!(agent.adapter().tool_kind("ViewImage"), None);
        }
    }

    #[test]
    fn claude_todo_input_becomes_steps_and_nothing_else_has_any() {
        use ktrlr_ops::agent::conversation::TodoStatus::{Completed, InProgress, Pending};
        let input = serde_json::json!({"todos":[
            {"content":"Read","status":"completed","activeForm":"Reading"},
            {"content":"Write","status":"in_progress","activeForm":"Writing"},
            {"content":"Test","status":"pending","activeForm":"Testing"},
            {"content":"Ship","status":"???","activeForm":"Shipping"},
        ]});
        let steps = Agent::Claude.adapter().todos("TodoWrite", &input);
        let shown: Vec<_> = steps.iter().map(|s| (s.text.as_str(), s.status)).collect();
        assert_eq!(shown, [("Read", Completed), ("Write", InProgress), ("Test", Pending), ("Ship", Pending)]);
        assert!(Agent::Claude.adapter().todos("Bash", &input).is_empty());
        assert!(Agent::Codex.adapter().todos("TodoWrite", &input).is_empty());
        assert!(Agent::Pi.adapter().todos("TodoWrite", &input).is_empty());

        let mut transcript = Transcript::default();
        crate::conversation::claude::Fold::default()
            .apply(&mut transcript, &serde_json::json!({"type":"assistant","message":{"id":"m1","content":[{"type":"tool_use","id":"t1","name":"TodoWrite","input":input}]}}));
        set_tool_kind(Agent::Claude.adapter(), &mut transcript.items[0]);
        assert_eq!(transcript.items[0].tool.as_ref().unwrap().todos.len(), 4);
    }

    #[test]
    fn a_folded_tool_call_gets_its_kind_from_the_agents_adapter() {
        let mut claude = Transcript::default();
        crate::conversation::claude::Fold::default()
            .apply(&mut claude, &serde_json::json!({"type":"assistant","message":{"id":"m1","content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"ls"}}]}}));
        let mut pi = Transcript::default();
        crate::conversation::pi::Fold::default().apply(&mut pi, &serde_json::json!({"type":"tool_execution_start","toolCallId":"t1","toolName":"bash","args":{}}));
        for (agent, transcript) in [(Agent::Claude, &mut claude), (Agent::Pi, &mut pi)] {
            let item = &mut transcript.items[0];
            assert_eq!(item.tool.as_ref().unwrap().kind, None);
            set_tool_kind(agent.adapter(), item);
            assert_eq!(item.tool.as_ref().unwrap().kind, Some(ToolKind::Shell));
        }
    }
}
