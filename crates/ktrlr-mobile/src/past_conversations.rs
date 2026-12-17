//! Continuing a past conversation in a session started from the phone: what the machine's agent has for the picked repository or
//! workspace (`conversation.past`), one of which `session.create` takes as `resume`.

use crate::hub::Hub;
use crate::model::{HubError, Session};
use crate::new_session::{NewSessionForm, NewSessionMode, display_names, machine_label, not_connected, rows};
use serde_json::{Value, json};

pub(crate) const LIMIT: usize = 50;

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct PastChoice {
    pub id: String,
    /// The name the person gave it, else its first message.
    pub title: String,
    pub branch: Option<String>,
    /// How many messages the person sent, when the machine counted them.
    pub turns: Option<u32>,
    /// 0 when the agent gave no time.
    pub updated_ms: i64,
    /// The session that runs it now, by name. It goes on there, so a new session cannot take it.
    pub running_in: Option<String>,
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct PastConversations {
    /// The agent whose conversations these are, by its display name.
    pub agent: String,
    /// Newest first.
    pub conversations: Vec<PastChoice>,
    /// Why there are none, or that older ones were left out.
    pub note: Option<String>,
}

/// The `conversation.past` params for the form's repository or workspace. None until one is picked. A chat takes no agent, as in
/// `create_params`, so it lists the agent its create starts.
fn past_params(form: &NewSessionForm, query: &str) -> Option<Value> {
    let mut params = json!({"machine": form.machine, "query": query.trim(), "limit": LIMIT});
    match form.mode {
        NewSessionMode::Code => {
            let repo = form.repo.as_ref()?;
            if repo.remote.is_empty() {
                params["path"] = json!(repo.path.as_ref()?);
            } else {
                params["remote"] = json!(repo.remote);
            }
            if let Some(agent) = form.agent.as_deref().map(str::trim).filter(|a| !a.is_empty()) {
                params["agent"] = json!(agent);
            }
        }
        NewSessionMode::Chat => params["workspace"] = json!(form.workspace.as_ref()?.id),
    }
    Some(params)
}

/// Whether the form names a place that can have past conversations.
#[uniffi::export]
pub fn can_list_past_conversations(form: &NewSessionForm) -> bool {
    past_params(form, "").is_some()
}

fn decode_past(reply: &Value, machine: &str, query: &str, sessions: &[Session]) -> PastConversations {
    let program = reply["agent"].as_str().unwrap_or_default();
    let agent = display_names().remove(program).unwrap_or_else(|| program.to_owned());
    let text = |row: &Value, key: &str| row[key].as_str().filter(|t| !t.is_empty()).map(str::to_owned);
    let conversations: Vec<PastChoice> = rows(reply, "conversations")
        .filter_map(|row| {
            let running_in = text(row, "held_session").map(|id| sessions.iter().find(|s| s.id == id).map_or(id, |s| s.name.clone())).or_else(|| text(row, "held").map(|_| "this session".into()));
            Some(PastChoice {
                id: text(row, "id")?,
                title: text(row, "title").unwrap_or_else(|| "Untitled conversation".into()),
                branch: text(row, "branch"),
                turns: row["turns"].as_u64().and_then(|n| n.try_into().ok()),
                updated_ms: row["updated_at"].as_i64().unwrap_or_default(),
                running_in,
            })
        })
        .collect();
    let note = match (text(reply, "unsupported"), conversations.len()) {
        (Some(why), _) => Some(why),
        (None, 0) if query.trim().is_empty() => Some(format!("{agent} has no past conversations here on {}.", machine_label(machine))),
        (None, 0) => Some("Nothing matches.".into()),
        (None, shown) if reply["truncated"] == true => Some(format!("The newest {shown} show. Search to find older ones.")),
        _ => None,
    };
    PastConversations { agent, conversations, note }
}

/// The `conversation.history` of a session: the same rows, where `held` is an agent of that session itself.
pub(crate) fn decode_history(reply: &Value, machine: &str, query: &str) -> PastConversations {
    decode_past(reply, machine, query, &[])
}

/// An older ktrl has no `conversation.past`: the hub itself does not know the op, and a hub refuses it for an older linked machine.
fn past_error(error: HubError, machine: &str) -> HubError {
    let HubError::Failed { kind, message } = error;
    let message = match kind.as_str() {
        "unknown_method" | "unsupported" => format!("Update ktrlr on {} to see past conversations.", machine_label(machine)),
        _ => message,
    };
    HubError::Failed { kind, message }
}

#[uniffi::export(async_runtime = "tokio")]
impl Hub {
    /// The past conversations a session of `form` could continue, with every word of `query` in the title, branch or id. Fails with
    /// `invalid` before a repository or workspace is picked and `unavailable` while the hub is not connected.
    pub async fn past_conversations(&self, form: NewSessionForm, query: String) -> Result<PastConversations, HubError> {
        let client = self.inner().client().ok_or_else(not_connected)?;
        let params = past_params(&form, &query).ok_or_else(|| HubError::Failed { kind: "invalid".into(), message: "Pick a repository or workspace first.".into() })?;
        let reply = client.call("conversation.past", params).await.map_err(|e| past_error(e.into(), &form.machine))?;
        Ok(decode_past(&reply, &form.machine, &query, &self.snapshot().sessions))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::new_session::{RepoChoice, WorkspaceChoice};

    fn form(mode: NewSessionMode) -> NewSessionForm {
        NewSessionForm { machine: "box".into(), mode, repo: None, workspace: None, name: String::new(), prompt: String::new(), agent: None, resume: None }
    }

    fn repo(remote: &str, path: Option<&str>) -> Option<RepoChoice> {
        Some(RepoChoice { machine: "box".into(), label: "api".into(), remote: remote.into(), path: path.map(str::to_owned) })
    }

    #[test]
    fn the_list_is_asked_for_the_place_and_agent_the_create_uses() {
        let lab = WorkspaceChoice { id: "box/workspace/lab".into(), machine: "box".into(), name: "Lab".into(), path: "/w".into(), problem: None };
        let cases = [
            (
                NewSessionForm { repo: repo("git@x:a/api.git", Some("/srv/api")), ..form(NewSessionMode::Code) },
                Some(json!({"machine": "box", "query": "fix", "limit": 50, "remote": "git@x:a/api.git"})),
            ),
            (
                NewSessionForm { repo: repo("", Some("/srv/notes")), agent: Some("codex".into()), ..form(NewSessionMode::Code) },
                Some(json!({"machine": "box", "query": "fix", "limit": 50, "path": "/srv/notes", "agent": "codex"})),
            ),
            (
                NewSessionForm { workspace: Some(lab), agent: Some("codex".into()), ..form(NewSessionMode::Chat) },
                Some(json!({"machine": "box", "query": "fix", "limit": 50, "workspace": "box/workspace/lab"})),
            ),
            (form(NewSessionMode::Code), None),
            (form(NewSessionMode::Chat), None),
        ];
        for (form, want) in cases {
            assert_eq!(past_params(&form, " fix "), want, "{form:?}");
            assert_eq!(can_list_past_conversations(&form), want.is_some());
        }
    }

    #[test]
    fn a_conversation_that_runs_names_its_session() {
        let sessions = [Session { id: "box/s-1".into(), name: "fix-menu".into(), ..Session::default() }];
        let reply = json!({"agent": "claude", "conversations": [
            {"id": "c-1", "title": "Fix the menu", "updated_at": 5, "turns": 3, "branch": "main", "folder": "/srv/api", "held": "claude", "held_session": "box/s-1"},
            {"id": "c-2", "title": "", "updated_at": 4, "folder": "/srv/api", "held": "claude", "held_session": "box/s-gone"},
            {"id": "c-3", "title": "Free", "updated_at": 3, "folder": "/srv/api"},
            {"title": "no id"},
        ]});
        let past = decode_past(&reply, "box", "", &sessions);
        assert_eq!((past.agent.as_str(), past.note), ("Claude", None));
        assert_eq!(
            past.conversations[0],
            PastChoice { id: "c-1".into(), title: "Fix the menu".into(), branch: Some("main".into()), turns: Some(3), updated_ms: 5, running_in: Some("fix-menu".into()) }
        );
        let rest: Vec<(&str, Option<&str>)> = past.conversations[1..].iter().map(|c| (c.title.as_str(), c.running_in.as_deref())).collect();
        assert_eq!(rest, [("Untitled conversation", Some("box/s-gone")), ("Free", None)]);
    }

    #[test]
    fn an_empty_or_cut_list_says_why() {
        let note = |reply: Value, query: &str| decode_past(&reply, "local", query, &[]).note;
        assert_eq!(note(json!({"agent": "claude", "conversations": []}), "").as_deref(), Some("Claude has no past conversations here on Hub."));
        assert_eq!(note(json!({"agent": "claude", "conversations": []}), "menu").as_deref(), Some("Nothing matches."));
        assert_eq!(note(json!({"agent": "amp", "conversations": [], "unsupported": "amp is not an agent ktrlr knows"}), "").as_deref(), Some("amp is not an agent ktrlr knows"));
        assert_eq!(note(json!({"agent": "claude", "conversations": [{"id": "c"}], "truncated": true}), "").as_deref(), Some("The newest 1 show. Search to find older ones."));
    }

    #[test]
    fn an_older_machine_asks_for_an_update() {
        let said = |kind: &str| past_error(HubError::Failed { kind: kind.into(), message: "as sent".into() }, "box").to_string();
        assert_eq!(said("unsupported"), "Update ktrlr on box to see past conversations.");
        assert_eq!(said("unknown_method"), "Update ktrlr on box to see past conversations.");
        assert_eq!(said("unavailable"), "as sent");
    }
}
