//! What differs between the agent CLIs, behind two traits: `AgentAdapter` holds an agent's static behaviour (its
//! command-line grammar and how a process starts), `Fold` one running process's protocol state.

use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::Arc;

use ktrlr_proto::RpcError;
use serde_json::Value;

use super::attachments::Attachments;
use super::store::TranscriptStore;
use super::{ModelNews, Settings, Signal, Slot, Transcript};
use ktrlr_ops::agent::conversation::{Item, ItemKind, ToolStatus};
use crate::Inner;

/// An agent CLI's side of the conversation view that needs no running process. An agent that lacks a feature keeps
/// the default, which says so (pi has no modes).
pub(crate) trait AgentAdapter: Sync {
    /// The program's name, as a session's command and the views name it.
    fn name(&self) -> &'static str;

    /// The permission modes `conversation.mode` offers.
    fn modes(&self) -> &'static [&'static str] {
        &[]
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

    /// Flags and options that take a value in the next word, so that word is never read as a flag.
    fn valued_options(&self) -> &'static [&'static str];

    /// The words of `line` and which of them carry a continue, resume or session flag, the agent's own conversation
    /// selector. Words after `--` and values of other options are never flags.
    fn resume_words(&self, line: &str) -> (Vec<Range<usize>>, Vec<bool>);

    /// `line` set to run in the agent's terminal on the conversation `id`.
    fn terminal_line(&self, line: &str, id: &str) -> String;

    /// The line that starts a new conversation under `id` chosen up front, for the agents that take one.
    fn fresh_line(&self, _line: &str, _id: &str) -> Option<String> {
        None
    }

    /// Whether the agent names its own conversation id, so the id a session holds is only the agent's once its
    /// transcript exists.
    fn names_own_thread(&self) -> bool {
        false
    }

    /// Whether a running process takes a new permission mode over its protocol. Otherwise the mode needs a new one.
    fn sets_mode_live(&self) -> bool {
        false
    }

    /// Whether a running process takes a new effort only at launch.
    fn effort_needs_restart(&self) -> bool {
        false
    }

    /// The agent's conversation files, under the config folder `inner`'s options name, else the one the agent's own
    /// environment names. None when neither is known: callers then keep the answer that does not need a transcript.
    fn store(&self, inner: &Inner) -> Option<Box<dyn TranscriptStore>>;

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

    /// The records that send the person's text.
    fn send(&mut self, text: &str, attachments: &Attachments) -> Vec<Value>;

    /// The record that answers the approval `request`. `held` is what `held_for` kept for it.
    fn answer(&self, request: &str, held: &Value, allow: bool, message: Option<&str>, answers: Option<&BTreeMap<String, Vec<String>>>) -> Value;

    /// The record that interrupts the running turn, if one can be.
    fn interrupt(&mut self) -> Option<Value>;

    /// What the agent said about its models since the last call.
    fn take_news(&mut self) -> ModelNews;

    /// The records that switch the running agent to `model` and `effort`, for the agents that take them at once.
    fn choose(&mut self, model: Option<&str>, effort: Option<&str>) -> Vec<Value>;

    /// What an answer to `request` needs later, kept when the tool asks.
    fn held_for(&self, request: &str, tool_input: Value) -> Value;

    /// The records that ask the running agent to switch to permission `mode`, for the agents that take it at once.
    fn set_mode(&mut self, _mode: &str) -> Vec<Value> {
        Vec::new()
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

/// An empty item of `kind`: the starting point every fold fills in with struct update syntax.
pub(super) fn item(id: impl Into<String>, kind: ItemKind) -> Item {
    Item { id: id.into(), kind, text: String::new(), tool: None, streaming: false, started_at: None, ended_at: None, event: None, images: Vec::new(), parent: None }
}

/// An item from a loaded history is finished: nothing in it streams or waits any more, so no tool stays running or
/// asking, and no approval request outlives the process that held it.
pub(super) fn settle(item: &mut Item) {
    item.streaming = false;
    if let Some(tool) = item.tool.as_mut().filter(|t| matches!(t.status, ToolStatus::Running | ToolStatus::Asking)) {
        tool.status = ToolStatus::Done;
        tool.request = None;
    }
}

/// The conversation id of `slot`'s session, made and kept on it when it has none. The flag says it was held already.
pub(super) fn held_id(inner: &Arc<Inner>, slot: &Slot) -> Result<(String, bool), RpcError> {
    match &slot.session.agent_session_id {
        Some(id) => Ok((id.clone(), true)),
        None => {
            let id = sessions::new_uuid();
            let kept = id.clone();
            super::update_slot(inner, &slot.key, move |_, held| *held = Some(kept))?;
            Ok((id, false))
        }
    }
}

/// The structured line of an agent that takes its conversation id on the command line (claude, pi): the session's
/// own command for a coding session, the workspace's agent line for a chat. `build` makes the line from the
/// command with the settings applied, the id and whether the conversation exists already.
pub(super) fn structured_line(
    adapter: &dyn AgentAdapter, inner: &Arc<Inner>, slot: &Slot, settings: &Settings, id: &str, resume: bool, flags: &str, build: fn(&str, &str, bool) -> String,
) -> Result<String, RpcError> {
    let (session, command) = (&slot.session, slot.command.as_str());
    Ok(match session.kind {
        sessions::Kind::Code => build(&adapter.with_settings(&crate::agent_sessions::wired(inner, command), settings, true), id, resume),
        sessions::Kind::Chat => match crate::chats::agent_line(inner, session, id, resume)? {
            (line, true) => format!("{} {flags}", adapter.with_settings(&line, settings, true)),
            (line, false) => build(&adapter.with_settings(&line, settings, true), id, resume),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversation::Agent;
    use ktrlr_ops::agent::conversation::ToolCall;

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
    fn each_adapter_names_its_modes() {
        assert_eq!(Agent::Claude.adapter().modes(), ["default", "acceptEdits", "plan", "auto", "dontAsk", "bypassPermissions"]);
        assert_eq!(Agent::Codex.adapter().modes(), ["read-only", "auto", "full-access"]);
        assert!(Agent::Pi.adapter().modes().is_empty());
    }

    #[test]
    fn settings_set_model_effort_and_mode_in_each_agents_flags() {
        assert_eq!(Agent::Claude.adapter().with_settings("claude", &settings(), false), "claude --model m-1 --effort high --permission-mode plan");
        assert_eq!(Agent::Codex.adapter().with_settings("codex", &Settings { mode: Some("auto"), ..settings() }, false), "codex --model m-1 -c model_reasoning_effort=high --ask-for-approval on-request --sandbox workspace-write");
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
        assert_eq!(super::super::without_resume_flags(line, Agent::Pi), "pi --model x -p hi");
    }

    #[test]
    fn only_claude_and_pi_start_a_conversation_under_an_id_up_front() {
        assert_eq!(Agent::Claude.adapter().fresh_line("claude --resume x", "i-1").as_deref(), Some("claude --session-id i-1"));
        assert_eq!(Agent::Pi.adapter().fresh_line("pi", "i-1").as_deref(), Some("pi --session-id i-1"));
        assert_eq!(Agent::Codex.adapter().fresh_line("codex", "i-1"), None);
    }
}
