//! Past conversations of an agent for a session's repo or chat folder (`conversation.history`), read from the agent's
//! own records on the session's machine (`.hive/research/2026-12-12-agent-conversation-history.md`).
//!
//! Checkouts are recycled and copied on write, so one repo's conversations sit under many folders: the scope matches
//! every checkout ktrlr makes of the repo by its folder name, including ones already deleted, whose records stay.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use ktrlr_ops::agent::conversation::{ConversationHistoryIn, ConversationHistoryOut, PastConversation};
use ktrlr_proto::{ErrorKind, RpcError};
use sessions::{Kind, Session};

use super::{Agent, ConvKey, agent_command, program};
use crate::Inner;
use crate::agent_sessions::{self, agent_name, live_terminals, main_agent, resolve};

/// A record up to this size is read whole, so its turns can be counted.
const WHOLE_LIMIT: u64 = 4 * 1024 * 1024;
/// How much of a bigger record is read for its title.
const HEAD_LIMIT: u64 = 256 * 1024;
/// The most records one call reads: a query that matches little stops here and says it was cut.
const READ_LIMIT: usize = 400;
const TITLE_CHARS: usize = 160;

/// The folders whose conversations belong to a session.
#[derive(Debug, Default)]
pub(crate) struct Scope {
    /// Exact folders, as given and as their real paths.
    pub folders: Vec<String>,
    /// Folder templates of the checkouts ktrlr makes of the repo: `<repos>/<name>-zzzzzz` and its `-cow-` and `-wt-`
    /// forms, where `zzzzzz` stands for any six letters or digits.
    pub checkouts: Vec<String>,
}

/// The six characters a checkout's random id takes in a template.
const ID_SLOT: &str = "zzzzzz";

impl Scope {
    /// Whether a folder name that the agent derives from a working folder with `encode` belongs to the scope.
    pub fn matches_encoded(&self, name: &str, encode: impl Fn(&str) -> String) -> bool {
        self.folders.iter().any(|f| encode(f) == name) || self.checkouts.iter().any(|t| fits_template(name, &encode(t)))
    }

    /// Whether working folder `path` belongs to the scope.
    pub fn matches_path(&self, path: &str) -> bool {
        self.matches_encoded(path, str::to_owned)
    }
}

fn fits_template(name: &str, template: &str) -> bool {
    let Some(at) = template.rfind(ID_SLOT) else { return false };
    name.len() == template.len()
        && name.is_char_boundary(at)
        && name.is_char_boundary(at + ID_SLOT.len())
        && name[..at] == template[..at]
        && name[at + ID_SLOT.len()..] == template[at + ID_SLOT.len()..]
        && name[at..at + ID_SLOT.len()].chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
}

/// What an agent's record says about one conversation.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Summary {
    pub id: String,
    pub title: String,
    pub turns: Option<u32>,
    pub branch: Option<String>,
    pub folder: Option<String>,
}

/// A message as a title: its first line that has text, cut to a length a row shows.
pub(crate) fn title_of(text: &str) -> String {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or_default();
    match line.char_indices().nth(TITLE_CHARS) {
        Some((cut, _)) => format!("{}…", line[..cut].trim_end()),
        None => line.to_owned(),
    }
}

fn scope(inner: &Inner, session: &Session) -> Scope {
    let mut folders = vec![session.path.clone()];
    let mut checkouts = Vec::new();
    if session.kind == Kind::Code && !session.remote.is_empty() {
        if let Ok(all) = inner.state().sessions.list() {
            folders.extend(all.into_iter().filter(|s| s.kind == Kind::Code && s.remote == session.remote).map(|s| s.path));
        }
        let name = sessions::remote::repo_name(&session.remote);
        for repos in real_and_given(&inner.repos_dir.to_string_lossy()) {
            for infix in ["", "-cow", "-wt"] {
                checkouts.push(format!("{}/{name}{infix}-{ID_SLOT}", repos.trim_end_matches('/')));
            }
        }
    }
    let mut folders: Vec<String> = folders.iter().flat_map(|f| real_and_given(f)).collect();
    folders.sort();
    folders.dedup();
    Scope { folders, checkouts }
}

/// A folder as given and as its real path: agents file a folder they reached through a link (/tmp on macOS) under
/// either.
fn real_and_given(folder: &str) -> Vec<String> {
    let mut both = vec![folder.to_owned()];
    if let Ok(real) = dunce::canonicalize(folder) {
        let real = real.to_string_lossy().into_owned();
        if real != folder {
            both.push(real);
        }
    }
    both
}

/// The agent programs whose records this daemon lists, and the ACP agents that said they can list and load.
fn listable(inner: &Inner) -> Vec<String> {
    let mut programs: Vec<String> =
        ["claude", "codex", "pi"].into_iter().filter(|name| Agent::named(name).and_then(|agent| agent.adapter().store(inner)).is_some_and(|store| store.lists())).map(str::to_owned).collect();
    programs.extend(inner.acp_capabilities.listable_programs());
    programs
}

/// The conversation ids the session's agents run now, with the name of the agent terminal that runs each and its core
/// address (none for a conversation view that holds it without a terminal).
fn held(inner: &Arc<Inner>, session: &Session) -> Vec<(String, String, Option<String>)> {
    let terminals = live_terminals(inner, session);
    let mut held: Vec<(String, String, Option<String>)> = terminals
        .iter()
        .filter(|t| t.is_live())
        .filter_map(|t| Some((t.labels.get(sessions::view::AGENT_SESSION_LABEL)?.clone(), t.labels.get(sessions::view::TERMINAL_LABEL)?.clone(), Some(t.address.clone()))))
        .collect();
    let main_terminal = main_agent(&terminals);
    let main_runs = main_terminal.is_some() || super::main_runs(inner, &session.id);
    if let (true, Some(id)) = (main_runs, &session.agent_session_id) {
        let command = session.launch.agent.as_deref().unwrap_or(agent_sessions::DEFAULT_AGENT);
        held.push((id.clone(), agent_name(command), main_terminal.map(|t| t.address.clone())));
    }
    held.extend(viewed_extras(inner, session).into_iter().map(|(id, name)| (id, name, None)));
    held
}

/// The conversation ids that extra agents running in the conversation view hold, with each agent's name.
fn viewed_extras(inner: &Inner, session: &Session) -> Vec<(String, String)> {
    let state = inner.state();
    let extras = session.props.get(ktrlr_ops::agent::conversation::CONVERSATIONS_PROP).and_then(|c| c.as_object());
    extras
        .into_iter()
        .flatten()
        .filter(|(name, _)| state.conversations.by_key.get(&ConvKey::extra(&session.id, name)).is_some_and(|c| c.status != ktrlr_ops::agent::conversation::ConversationStatus::Stopped))
        .filter_map(|(name, entry)| Some((entry.get("agent_session_id")?.as_str()?.to_owned(), name.clone())))
        .collect()
}

/// The conversation view that runs conversation `id` now: `Some(None)` for the session's own agent, `Some(Some(name))`
/// for an extra agent. None when no conversation view runs it.
pub(crate) fn conversation_view_holding(inner: &Inner, session: &Session, id: &str) -> Option<Option<String>> {
    let main = ktrlr_ops::agent::conversation::AgentView::of(&session.props) == ktrlr_ops::agent::conversation::AgentView::Conversation
        && super::main_runs(inner, &session.id)
        && session.agent_session_id.as_deref() == Some(id);
    if main {
        return Some(None);
    }
    viewed_extras(inner, session).into_iter().find(|(held, _)| held == id).map(|(_, name)| Some(name))
}

/// The text of a record for a summary, and whether it is the whole record.
fn read_record(path: &Path, size: u64) -> Option<(String, bool)> {
    let whole = size <= WHOLE_LIMIT;
    let mut bytes = Vec::new();
    std::fs::File::open(path).ok()?.take(if whole { WHOLE_LIMIT } else { HEAD_LIMIT }).read_to_end(&mut bytes).ok()?;
    if !whole {
        bytes.truncate(bytes.iter().rposition(|b| *b == b'\n').map_or(0, |end| end + 1));
    }
    Some((String::from_utf8_lossy(&bytes).into_owned(), whole))
}

fn matches_query(row: &PastConversation, words: &[String]) -> bool {
    let text = format!("{} {} {}", row.title, row.branch.as_deref().unwrap_or_default(), row.id).to_lowercase();
    words.iter().all(|w| text.contains(w.as_str()))
}

pub(super) fn history(inner: &Arc<Inner>, input: ConversationHistoryIn) -> Result<ConversationHistoryOut, RpcError> {
    let session = resolve(&inner.state(), &input.session)?;
    let program = match &input.agent {
        Some(agent) => program(agent),
        None => program(&agent_command(inner, &session)?),
    };
    let listable = listable(inner);
    let mut out = ConversationHistoryOut { session: session.id.clone(), machine: session.machine.clone(), agent: program.clone(), listable, ..Default::default() };
    if let Some(acp) = super::acp::named(&program) {
        return acp_history(inner, &session, acp, &input, out);
    }
    let store = Agent::named(&program).and_then(|agent| agent.adapter().store(inner)).filter(|store| store.lists());
    let Some(store) = store else {
        out.unsupported = Some(match Agent::named(&program) {
            Some(_) => format!("{program} keeps no history ktrlr can list"),
            None => format!("{program} is not an agent ktrlr knows"),
        });
        return Ok(out);
    };
    if input.limit == 0 {
        return Ok(out);
    }
    let scope = scope(inner, &session);
    let mut files: Vec<(i64, u64, PathBuf)> = store
        .candidates(&scope)
        .into_iter()
        .filter_map(|path| {
            let meta = std::fs::metadata(&path).ok()?;
            let at = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_millis() as i64;
            Some((at, meta.len(), path))
        })
        .collect();
    files.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.2.cmp(&b.2)));
    let words: Vec<String> = input.query.split_whitespace().map(str::to_lowercase).collect();
    let held = held(inner, &session);
    let limit = input.limit as usize;
    for (read, (at, size, path)) in files.iter().enumerate() {
        if out.conversations.len() == limit || read == READ_LIMIT {
            out.truncated = true;
            break;
        }
        let Some((text, whole)) = read_record(path, *size) else { continue };
        let Some(summary) = store.summary(path, &text, whole) else { continue };
        let row = PastConversation {
            held: held.iter().find(|(id, ..)| *id == summary.id).map(|(_, name, _)| name.clone()),
            held_terminal: held.iter().find(|(id, ..)| *id == summary.id).and_then(|(.., address)| address.clone()),
            id: summary.id,
            title: summary.title,
            updated_at: *at,
            turns: summary.turns,
            branch: summary.branch.filter(|b| !b.is_empty()),
            folder: summary.folder.unwrap_or_default(),
        };
        if matches_query(&row, &words) {
            out.conversations.push(row);
        }
    }
    Ok(out)
}

/// An ACP agent's conversations: from its own `session/list`, asked through a short-lived process of the agent. What it
/// can do is known once any `initialize` of it was seen; until then the first call here starts the probe, also for limit 0.
fn acp_history(inner: &Arc<Inner>, session: &Session, acp: &'static super::acp::Program, input: &ConversationHistoryIn, mut out: ConversationHistoryOut) -> Result<ConversationHistoryOut, RpcError> {
    let session_command = agent_command(inner, session)?;
    // A full command as `agent` (the one `session.open` takes) is the line to probe, unless the session's own agent is this program.
    let command = match &input.agent {
        Some(given) if program(&session_command) != acp.name => given.trim().to_owned(),
        _ => session_command.clone(),
    };
    let base = if command == session_command { super::protocol_command(inner, session, &command)? } else { agent_sessions::wired(inner, &command) };
    let line = acp.acp_line(&acp.without_resume_flags(&base));
    let known = inner.acp_capabilities.get(acp.name, &line);
    if let Some(missing) = known.and_then(|c| c.missing(acp.name)) {
        out.unsupported = Some(missing);
        return Ok(out);
    }
    if known.is_some() && input.limit == 0 {
        return Ok(out);
    }
    let folders = scope(inner, session).folders;
    let probed = super::acp_list::probe(inner, session, acp.name, &line, &folders, input.limit > 0)
        .map_err(|e| RpcError::new(ErrorKind::Unavailable, format!("cannot list {}'s past conversations: {e}", acp.name)))?;
    out.listable = listable(inner);
    if let Some(missing) = probed.capabilities.missing(acp.name) {
        out.unsupported = Some(missing);
        return Ok(out);
    }
    let held = held(inner, session);
    let words: Vec<String> = input.query.split_whitespace().map(str::to_lowercase).collect();
    let mut rows: Vec<PastConversation> = probed
        .conversations
        .into_iter()
        .map(|listed| PastConversation {
            held: held.iter().find(|(id, ..)| *id == listed.id).map(|(_, name, _)| name.clone()),
            held_terminal: held.iter().find(|(id, ..)| *id == listed.id).and_then(|(.., address)| address.clone()),
            id: listed.id,
            title: listed.title,
            updated_at: listed.updated_at,
            turns: None,
            branch: None,
            folder: listed.folder,
        })
        .filter(|row| matches_query(row, &words))
        .collect();
    rows.sort_by(|a, b| b.updated_at.cmp(&a.updated_at).then_with(|| a.id.cmp(&b.id)));
    out.truncated = probed.cut || rows.len() > input.limit as usize;
    rows.truncate(input.limit as usize);
    out.conversations = rows;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn claude_name(path: &str) -> String {
        path.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '-' }).collect()
    }

    #[test]
    fn a_scope_matches_every_checkout_of_the_repo_and_nothing_else() {
        let scope = Scope { folders: vec!["/work/app".into()], checkouts: vec!["/d/repos/app-zzzzzz".into(), "/d/repos/app-cow-zzzzzz".into(), "/d/repos/app-wt-zzzzzz".into()] };
        for yes in ["/work/app", "/d/repos/app-ab12cd", "/d/repos/app-cow-x9y8z7", "/d/repos/app-wt-000000"] {
            assert!(scope.matches_path(yes), "{yes}");
            assert!(scope.matches_encoded(&claude_name(yes), claude_name), "{yes} as claude names it");
        }
        for no in ["/work/app2", "/d/repos/my-app-ab12cd", "/d/repos/app-cow-ab12c", "/d/repos/app-ABCDEF", "/d/repos/app-ab12cd/sub", "/d/repos/other-ab12cd"] {
            assert!(!scope.matches_path(no), "{no}");
            assert!(!scope.matches_encoded(&claude_name(no), claude_name), "{no} as claude names it");
        }
    }

    #[test]
    fn a_title_is_the_first_line_with_text_cut_to_a_row() {
        assert_eq!(title_of("\n  fix the build \nmore"), "fix the build");
        let long = "x".repeat(400);
        assert_eq!(title_of(&long).chars().count(), TITLE_CHARS + 1);
    }
}
