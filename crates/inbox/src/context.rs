//! What an action's templates render over. The daemon of the machine that runs the action builds it, so every value is as that
//! machine sees it: its own sessions are `local/...`. `api/schemas/template-context.schema.json` is generated from these types and
//! locked, and the guide's table of fields is checked against it.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::Serialize;
use serde_json::Value;

/// The root of an action template: `{{ session.repo.web_url }}`, `{{ item.url }}`, `{{ inputs.notes }}`, `{{ machine.name }}`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, JsonSchema)]
pub struct Context {
    /// The machine the action runs on.
    pub machine: MachineContext,
    /// The session of a session or statusbar action; null for an item action.
    pub session: Option<SessionContext>,
    /// The item of an item action, as its source wrote it (`id`, `kind`, `title`, `url`, `repo`, `state` and whatever else the
    /// source sends; `{{ item | tojson }}` shows it). Null for a session or statusbar action.
    pub item: Option<Value>,
    /// The values the person filled in, by input name. An input left empty is an empty string.
    pub inputs: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, JsonSchema)]
pub struct MachineContext {
    /// The computer's name, for people to read.
    pub name: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, JsonSchema)]
pub struct SessionContext {
    /// Qualified, `<machine>/s-...`.
    pub id: String,
    pub name: String,
    /// The checkout's folder on the session's machine.
    pub path: String,
    pub branch: String,
    /// The session's machine, as the machine that runs the action names it.
    pub machine: String,
    /// The repository the checkout's remote points at; null when it has none.
    pub repo: Option<RepoContext>,
    /// The branch's pull request; null when it has none.
    pub pr: Option<PrContext>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, JsonSchema)]
pub struct RepoContext {
    pub owner: String,
    pub name: String,
    /// `owner/name`.
    pub full_name: String,
    /// The git remote, as the checkout has it.
    pub remote: String,
    /// The repository's web page, made from the remote. Empty when the remote is not a forge address.
    pub web_url: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, JsonSchema)]
pub struct PrContext {
    pub number: u64,
    pub url: String,
    pub title: String,
    /// `open`, `merged` or `closed`.
    pub state: String,
    pub draft: bool,
    /// `passing`, `failing` or `pending`; null when the pull request has no checks.
    pub checks: Option<String>,
}

impl RepoContext {
    /// The repository of `full_name` (`owner/name`) cloned from `remote`. None when `full_name` is not `owner/name`.
    pub fn new(full_name: &str, remote: &str) -> Option<RepoContext> {
        let (owner, name) = full_name.trim().split_once('/').filter(|(owner, name)| !owner.is_empty() && !name.is_empty())?;
        Some(RepoContext {
            owner: owner.to_owned(),
            name: name.to_owned(),
            full_name: full_name.trim().to_owned(),
            remote: remote.to_owned(),
            web_url: crate::actions::remote_web_url(remote).unwrap_or_default(),
        })
    }
}

impl SessionContext {
    /// The branch's pull request, else the repository's web page, else empty: what `KTRLR_SESSION_WEB_URL` holds.
    pub fn web_url(&self) -> &str {
        match (&self.pr, &self.repo) {
            (Some(pr), _) if !pr.url.is_empty() => &pr.url,
            (_, Some(repo)) => &repo.web_url,
            _ => "",
        }
    }
}

impl Context {
    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).expect("a context is JSON")
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::template;

    fn session(pr: Option<PrContext>) -> SessionContext {
        SessionContext {
            id: "local/s-1".into(),
            name: "api".into(),
            path: "/code/api".into(),
            branch: "fix".into(),
            machine: "local".into(),
            repo: RepoContext::new("acme/api", "git@github.com:acme/api.git"),
            pr,
        }
    }

    #[test]
    fn a_repo_splits_its_name_and_finds_its_web_page() {
        let repo = RepoContext::new("acme/api", "git@github.com:acme/api.git").unwrap();
        assert_eq!((repo.owner.as_str(), repo.name.as_str(), repo.web_url.as_str()), ("acme", "api", "https://github.com/acme/api"));
        assert_eq!(RepoContext::new("acme/api", "/code/api").unwrap().web_url, "");
        assert_eq!(RepoContext::new("", "x"), None);
        assert_eq!(RepoContext::new("acme", "x"), None);
    }

    #[test]
    fn a_template_falls_back_from_the_pull_request_to_the_repository() {
        let url = "{{ session.pr.url or session.repo.web_url }}";
        let without = Context { session: Some(session(None)), ..Context::default() };
        assert_eq!(template::render(url, &without.to_value()).as_deref(), Ok("https://github.com/acme/api"));
        assert_eq!(without.session.as_ref().unwrap().web_url(), "https://github.com/acme/api");
        let pr = PrContext { number: 7, url: "https://github.com/acme/api/pull/7".into(), state: "open".into(), ..PrContext::default() };
        let with = Context { session: Some(session(Some(pr))), ..Context::default() };
        assert_eq!(template::render(url, &with.to_value()).as_deref(), Ok("https://github.com/acme/api/pull/7"));
        assert_eq!(template::render("{{ session.repo.owner }}/{{ session.pr.number }}", &with.to_value()).as_deref(), Ok("acme/7"));
    }

    #[test]
    fn an_item_action_has_no_session_and_a_session_action_no_item() {
        let item = Context { item: Some(json!({"url": "u"})), ..Context::default() };
        assert!(template::render("{{ session.name }}", &item.to_value()).is_err());
        assert_eq!(template::render("{{ item.url }}{% if session %}!{% endif %}", &item.to_value()).as_deref(), Ok("u"));
        let session = Context { session: Some(session(None)), ..Context::default() };
        assert!(template::render("{{ item.url }}", &session.to_value()).is_err());
    }
}
