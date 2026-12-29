//! A share guest's answer to the agent's question or command approval. The share decides who the guest is and what it may do (`check`), and
//! this decides, in the same hold of the state lock, that the exact ask is still open, builds the agent's record through its fold, takes the
//! ask out and queues the record. A role change, a level change or the share's end takes the same lock, so each lands either before the
//! check, and the answer does nothing, or after the record is queued, and the answer counts as the host's would.

use std::collections::BTreeMap;
use std::sync::Arc;

use ktrlr_ops::agent::conversation::{ConversationStatus, MessageFrom, QUESTION_TOOL, ToolCall, ToolStatus};
use ktrlr_proto::{ErrorKind, RpcError};

use super::adapter::GuestAnswer;
use super::input::Limits;
use super::{ConvKey, allowed, now_ms, publish_changed, publish_expired, publish_item, queue, replay_conflict, stamp};
use crate::{Inner, State};

/// What the share vouches for, read under the lock that decides the answer.
pub(crate) struct Gate {
    pub(crate) share: String,
    pub(crate) guest: u8,
    /// The guest's name as the host shows it.
    pub(crate) name: String,
    /// A person at the host said yes to Editors' words reaching the agent (#430): only then may the answer hold typed text.
    pub(crate) free_text: bool,
    /// The share's own salt for its ask ids (`ask_id`).
    pub(crate) salt: [u8; 16],
    /// The guest sees only rows that started after this, when the share hides its history.
    pub(crate) shown_after: Option<u64>,
}

/// A guest's answer as its frame carried it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Asked {
    pub(crate) ask: String,
    pub(crate) allow: bool,
    pub(crate) answers: BTreeMap<String, Vec<String>>,
    pub(crate) message: Option<String>,
}

/// An answer that reached the agent's input.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Settled {
    pub(crate) item: String,
    pub(crate) tool: String,
    /// `allowed`, `denied` or `answered`.
    pub(crate) outcome: &'static str,
}

/// Why typed text needs more than the Editor role.
pub(crate) const NO_FREE_TEXT: &str = "Typed answers need the host's yes for Editors: pick one of the options";
const GONE: &str = "This question is no longer open";

/// The share's id for an ask: a digest of the share's salt, the process that asks, the tool call and the agent's request id. A process that
/// numbers its requests from 0 again, or a tool call that comes back with the same id, never matches an id a guest already holds, and a guest
/// cannot make one up for an ask it was not shown.
pub(crate) fn ask_id(salt: &[u8; 16], run: &str, tool: &str, request: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    for part in [&salt[..], run.as_bytes(), tool.as_bytes(), request.as_bytes()] {
        hash.update((part.len() as u64).to_le_bytes());
        hash.update(part);
    }
    let digest = hash.finalize();
    let hex: String = digest.iter().take(12).map(|b| format!("{b:02x}")).collect();
    format!("a{hex}")
}

/// The run of conversation `key`'s process, which ask ids bind to. None while no process runs.
pub(crate) fn run_of(state: &State, key: &ConvKey) -> Option<String> {
    state.conversations.by_key.get(key)?.process.as_ref().map(|process| process.run.clone())
}

/// One question of an agent's question tool, as `src/question_card.rs` reads it.
struct Question {
    id: String,
    labels: Vec<String>,
    multi: bool,
    /// Typed text is an answer too.
    other: bool,
}

/// The questions of a question tool: claude's AskUserQuestion (keyed by its text, always takes typed text), codex's request_user_input and
/// the adapters' neutral tool (keyed by id, typed text when `isOther`). None for any other tool.
fn questions(tool: &ToolCall) -> Option<Vec<Question>> {
    let by_text = match tool.name.as_str() {
        "AskUserQuestion" => true,
        "request_user_input" => false,
        name if name == QUESTION_TOOL => false,
        _ => return None,
    };
    let text = |v: &serde_json::Value| v.as_str().unwrap_or_default().to_owned();
    let asked = tool.input["questions"].as_array()?;
    Some(
        asked
            .iter()
            .map(|q| Question {
                id: if by_text { text(&q["question"]) } else { text(&q["id"]) },
                labels: q["options"].as_array().into_iter().flatten().map(|o| text(&o["label"])).collect(),
                multi: q["multiSelect"] == true,
                other: by_text || q["isOther"] == true,
            })
            .collect(),
    )
}

/// The guest's answer as the agent's fold takes it, or why the guest may not give it. Answers go only with an allow of a question tool; each
/// pick is one of the question's options, or typed text where the question takes it and the share allows it. Typed text is cleaned as chat
/// is and, where the model reads it, carries the guest's name (`authored`).
fn normalized(tool: &ToolCall, asked: &Asked, gate: &Gate, text_is_data: bool, authored: &dyn Fn(&str) -> String) -> Result<GuestAnswer, &'static str> {
    let typed = |text: &str| {
        let clean = ::share::wire::clean_chat_text(text);
        if text_is_data { clean } else { authored(&clean) }
    };
    let mut answers = BTreeMap::new();
    if !asked.answers.is_empty() {
        if !asked.allow {
            return Err("A decline takes no answers");
        }
        let questions = questions(tool).ok_or("This ask takes no answers")?;
        for (id, picks) in &asked.answers {
            let question = questions.iter().find(|q| &q.id == id).ok_or("The answer names a question the agent did not ask")?;
            if picks.is_empty() || (!question.multi && picks.len() > 1) {
                return Err("Pick one option for this question");
            }
            let mut kept = Vec::with_capacity(picks.len());
            for pick in picks {
                if question.labels.contains(pick) {
                    kept.push(pick.clone());
                } else if !question.other {
                    return Err("Pick one of the agent's options");
                } else if !gate.free_text {
                    return Err(NO_FREE_TEXT);
                } else {
                    kept.push(typed(pick));
                }
            }
            answers.insert(id.clone(), kept);
        }
    }
    let message = match asked.message.as_deref() {
        Some(_) if !gate.free_text => return Err(NO_FREE_TEXT),
        Some(message) => Some(typed(message)),
        None => None,
    };
    Ok(GuestAnswer { allow: asked.allow, answers: (!answers.is_empty()).then_some(answers), message })
}

/// Whether the row a guest got for this tool call held its input whole: a cut command, path, diff or question is not one to allow.
fn read_whole(tool: &ToolCall) -> bool {
    crate::share::answers::input_reaches_guests_whole(&tool.input)
}

fn conflict(why: impl Into<String>) -> RpcError {
    RpcError::new(ErrorKind::Conflict, why)
}

/// Decides guest answer `asked` to conversation `key` and queues its record for the agent; see the module's note for the order. `check` is the
/// share's side and runs first in the same hold. Waits for the record to reach the agent after the lock.
pub(crate) fn guest_answer(inner: &Arc<Inner>, key: &ConvKey, asked: &Asked, check: &dyn Fn(&State) -> Result<Gate, RpcError>, authored: &dyn Fn(&str, &str) -> String) -> Result<Settled, RpcError> {
    let mut went_idle = false;
    let (ticket, limits, settled) = {
        let mut state = inner.state();
        let gate = check(&state)?;
        let conversation = state.conversations.by_key.get_mut(key).ok_or_else(|| conflict(GONE))?;
        replay_conflict(conversation, &key.session, "answer again")?;
        let expired = conversation.expire(now_ms());
        if !expired.is_empty() {
            went_idle = publish_expired(&mut state, key, &expired);
        }
        let conversation = state.conversations.by_key.get_mut(key).ok_or_else(|| conflict(GONE))?;
        let process = conversation.process.as_ref().ok_or_else(|| conflict("The agent is not running"))?;
        let (run, stdin) = (process.run.clone(), Arc::clone(&process.stdin));
        let found = conversation.transcript.items.iter().find(|item| {
            item.tool.as_ref().is_some_and(|tool| {
                tool.status == ToolStatus::Asking
                    && tool.request.as_deref().is_some_and(|request| conversation.asking.contains_key(request) && ask_id(&gate.salt, &run, &item.id, request) == asked.ask)
            })
        });
        let Some(item) = found.filter(|item| gate.shown_after.is_none_or(|after| item.started_at.is_some_and(|started| started > after))) else {
            return Err(RpcError::new(ErrorKind::NotFound, GONE));
        };
        let (item_id, tool) = (item.id.clone(), item.tool.clone().expect("found by its tool"));
        let request = tool.request.clone().expect("found by its request");
        if asked.allow && (tool.host_only || !read_whole(&tool)) {
            return Err(conflict("Only the host can allow this"));
        }
        let driver = conversation.driver.as_mut().ok_or_else(|| conflict("The agent is not running"))?;
        let answer = normalized(&tool, asked, &gate, driver.answer_text_is_data(), &|text| authored(&gate.name, text)).map_err(conflict)?;
        let held = conversation.asking.get(&request).cloned().unwrap_or_default();
        let record = driver.guest_answer(&request, &held, &tool, &answer).map_err(conflict)?;
        conversation.asking.remove(&request);
        driver.closed(&request);
        let now = now_ms();
        let changed = conversation.transcript.items.iter_mut().find(|i| i.id == item_id).map(|item| {
            let call = item.tool.as_mut().expect("found by its tool");
            call.request = None;
            call.status = if answer.allow { allowed(call) } else { ToolStatus::Denied };
            call.answered_by = Some(MessageFrom { guest: Some(gate.guest), share: Some(gate.share.clone()), name: gate.name.clone() });
            stamp(item, now);
            item.clone()
        });
        conversation.status = if conversation.asking.is_empty() { conversation.unblocked() } else { ConversationStatus::Blocked };
        conversation.refresh_activity();
        went_idle |= conversation.status == ConversationStatus::Idle;
        let ticket = stdin.push(&record, None);
        let limits = Limits::both(stdin.limits().reads);
        if let Some(item) = changed {
            publish_item(&mut state, key, &item);
        }
        publish_changed(&mut state, key);
        let outcome = match (answer.allow, answer.answers.is_some()) {
            (true, true) => "answered",
            (true, false) => "allowed",
            (false, _) => "denied",
        };
        (ticket, limits, Settled { item: item_id, tool: tool.name, outcome })
    };
    if let Err(refused) = ticket.wait(limits) {
        tracing::info!(session = %key.session, agent = %key.agent, "a guest's answer did not reach the agent: {refused:?}");
    }
    if went_idle {
        queue::deliver_next(inner, key);
    }
    Ok(settled)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn gate(free_text: bool) -> Gate {
        Gate { share: "sh-1".into(), guest: 2, name: "Alex".into(), free_text, salt: [7; 16], shown_after: None }
    }

    fn asked(allow: bool, answers: &[(&str, &[&str])], message: Option<&str>) -> Asked {
        Asked { ask: "a1".into(), allow, answers: answers.iter().map(|(q, picks)| ((*q).to_owned(), picks.iter().map(|p| (*p).to_owned()).collect())).collect(), message: message.map(str::to_owned) }
    }

    fn tool(name: &str, input: serde_json::Value) -> ToolCall {
        ToolCall { name: name.into(), input, status: ToolStatus::Asking, request: Some("r1".into()), ..ToolCall::default() }
    }

    fn by(name: &str, text: &str) -> String {
        format!("[{name}] {text}")
    }

    fn claude_question() -> ToolCall {
        tool("AskUserQuestion", json!({"questions": [{"question": "Which database?", "options": [{"label": "Postgres"}, {"label": "SQLite"}], "multiSelect": false}]}))
    }

    #[test]
    fn a_deny_with_answers_on_a_command_stays_a_deny_and_carries_no_answers() {
        let bash = tool("Bash", json!({"command": "rm -rf /"}));
        assert_eq!(normalized(&bash, &asked(false, &[("q", &["Yes"])], None), &gate(true), false, &|t| by("Alex", t)), Err("A decline takes no answers"));
        assert_eq!(normalized(&bash, &asked(true, &[("q", &["Yes"])], None), &gate(true), false, &|t| by("Alex", t)), Err("This ask takes no answers"));
        let plain = normalized(&bash, &asked(false, &[], None), &gate(false), false, &|t| by("Alex", t)).unwrap();
        assert_eq!(plain, GuestAnswer { allow: false, answers: None, message: None });
    }

    #[test]
    fn an_editor_picks_the_offered_options_and_types_only_under_the_yes() {
        let question = claude_question();
        let picked = normalized(&question, &asked(true, &[("Which database?", &["SQLite"])], None), &gate(false), false, &|t| by("Alex", t)).unwrap();
        assert_eq!(picked.answers.unwrap()["Which database?"], ["SQLite"]);
        assert_eq!(normalized(&question, &asked(true, &[("Which database?", &["MySQL"])], None), &gate(false), false, &|t| by("Alex", t)), Err(NO_FREE_TEXT));
        assert_eq!(normalized(&question, &asked(false, &[], Some("no")), &gate(false), false, &|t| by("Alex", t)), Err(NO_FREE_TEXT));
        let typed = normalized(&question, &asked(true, &[("Which database?", &["My\u{202e}SQL"])], None), &gate(true), false, &|t| by("Alex", t)).unwrap();
        assert_eq!(typed.answers.unwrap()["Which database?"], ["[Alex] MySQL"], "cleaned, with its author");
        let denied = normalized(&question, &asked(false, &[], Some("use the other one")), &gate(true), false, &|t| by("Alex", t)).unwrap();
        assert_eq!(denied.message.as_deref(), Some("[Alex] use the other one"));
    }

    #[test]
    fn typed_text_for_a_dialog_value_carries_no_author() {
        let dialog = tool(QUESTION_TOOL, json!({"questions": [{"id": "answer", "question": "Name?", "options": [], "isOther": true}], "piDialog": "input"}));
        let typed = normalized(&dialog, &asked(true, &[("answer", &["main"])], None), &gate(true), true, &|t| by("Alex", t)).unwrap();
        assert_eq!(typed.answers.unwrap()["answer"], ["main"]);
        assert_eq!(normalized(&dialog, &asked(true, &[("answer", &["main"])], None), &gate(false), true, &|t| by("Alex", t)), Err(NO_FREE_TEXT));
    }

    #[test]
    fn a_pick_outside_the_question_or_too_many_picks_is_refused() {
        let codex = tool("request_user_input", json!({"questions": [{"id": "db", "question": "Which?", "options": [{"label": "A"}, {"label": "B"}], "isOther": false}]}));
        assert_eq!(normalized(&codex, &asked(true, &[("db", &["C"])], None), &gate(true), false, &|t| by("Alex", t)), Err("Pick one of the agent's options"));
        assert_eq!(normalized(&codex, &asked(true, &[("db", &["A", "B"])], None), &gate(true), false, &|t| by("Alex", t)), Err("Pick one option for this question"));
        assert_eq!(normalized(&codex, &asked(true, &[("other", &["A"])], None), &gate(true), false, &|t| by("Alex", t)), Err("The answer names a question the agent did not ask"));
        let multi = tool("AskUserQuestion", json!({"questions": [{"question": "Q", "options": [{"label": "A"}, {"label": "B"}], "multiSelect": true}]}));
        assert!(normalized(&multi, &asked(true, &[("Q", &["A", "B"])], None), &gate(false), false, &|t| by("Alex", t)).is_ok());
    }

    #[test]
    fn an_ask_id_names_one_process_one_call_and_one_request_of_one_share() {
        let id = ask_id(&[1; 16], "run-1", "toolu_1", "7");
        assert!(::share::wire::valid_proposal_id(&id), "{id}");
        assert_eq!(id, ask_id(&[1; 16], "run-1", "toolu_1", "7"));
        for other in [ask_id(&[2; 16], "run-1", "toolu_1", "7"), ask_id(&[1; 16], "run-2", "toolu_1", "7"), ask_id(&[1; 16], "run-1", "toolu_2", "7"), ask_id(&[1; 16], "run-1", "toolu_1", "8")] {
            assert_ne!(id, other);
        }
        assert_ne!(ask_id(&[1; 16], "run-1", "a", "bc"), ask_id(&[1; 16], "run-1", "ab", "c"), "the parts cannot slide into each other");
    }
}
