//! The pull request of a checkout's branch, as a forge reports it. Each forge's lookup lives in the daemon and maps its answer to this type.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PullRequest {
    pub number: u64,
    pub url: String,
    /// `open`, `merged` or `closed`.
    pub state: String,
    pub draft: bool,
    /// `passing`, `failing` or `pending`; None when the pull request has no checks.
    pub checks: Option<String>,
    #[serde(default)]
    pub title: String,
    /// The pull request's own line counts, as its forge reports them.
    #[serde(default)]
    pub additions: u64,
    #[serde(default)]
    pub deletions: u64,
}

/// Maps the output of `gh pr view --json number,url,state,isDraft,statusCheckRollup,title,additions,deletions`. None when the JSON is not that shape or the state is unknown.
pub fn from_gh_json(json: &str) -> Option<PullRequest> {
    let view: GhView = serde_json::from_str(json).ok()?;
    let state = match view.state.as_str() {
        "OPEN" => "open",
        "MERGED" => "merged",
        "CLOSED" => "closed",
        _ => return None,
    };
    Some(PullRequest { number: view.number, url: view.url, state: state.to_owned(), draft: view.is_draft, checks: rollup(&view.status_check_rollup), title: view.title, additions: view.additions, deletions: view.deletions })
}

/// A Gitea or Forgejo pull request from the pulls list, before its checks are known.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GiteaPull {
    pub number: u64,
    pub url: String,
    pub state: String,
    pub draft: bool,
    /// The head commit, whose combined status gives the checks.
    pub sha: String,
    pub title: String,
    pub additions: u64,
    pub deletions: u64,
}

impl GiteaPull {
    pub fn with_checks(self, checks: Option<String>) -> PullRequest {
        PullRequest { number: self.number, url: self.url, state: self.state, draft: self.draft, checks, title: self.title, additions: self.additions, deletions: self.deletions }
    }
}

#[derive(Deserialize)]
struct GiteaPullJson {
    number: u64,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    state: String,
    #[serde(default)]
    merged: bool,
    #[serde(default)]
    title: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    additions: u64,
    #[serde(default)]
    deletions: u64,
    head: GiteaHead,
}

#[derive(Deserialize)]
struct GiteaHead {
    #[serde(rename = "ref", default)]
    branch: String,
    #[serde(default)]
    sha: String,
}

/// The first pull request of `branch` in a `GET /repos/{owner}/{repo}/pulls` answer. The caller asks for the most recently updated first, so a branch with several pull requests shows the latest. None when the JSON is not a list, no head matches or the state is unknown.
pub fn gitea_pull_for_branch(json: &str, branch: &str) -> Option<GiteaPull> {
    let pulls: Vec<GiteaPullJson> = serde_json::from_str(json).ok()?;
    let pull = pulls.into_iter().find(|p| p.head.branch == branch)?;
    let state = match (pull.merged, pull.state.as_str()) {
        (true, _) => "merged",
        (false, "open") => "open",
        (false, "closed") => "closed",
        _ => return None,
    };
    // Gitea has no draft flag on older versions: a "WIP:" or "[WIP]" title prefix is its convention.
    let lower = pull.title.trim_start().to_lowercase();
    let draft = pull.draft || lower.starts_with("wip:") || lower.starts_with("[wip]");
    Some(GiteaPull { number: pull.number, url: pull.html_url, state: state.to_owned(), draft, sha: pull.head.sha, title: pull.title, additions: pull.additions, deletions: pull.deletions })
}

/// The checks of a `GET /repos/{owner}/{repo}/commits/{sha}/status` answer. None when the commit has no statuses or the JSON is not that shape.
pub fn gitea_checks(json: &str) -> Option<String> {
    #[derive(Deserialize)]
    struct Combined {
        #[serde(default)]
        state: String,
        #[serde(default)]
        statuses: Vec<serde_json::Value>,
    }
    let combined: Combined = serde_json::from_str(json).ok()?;
    if combined.statuses.is_empty() {
        return None;
    }
    match combined.state.as_str() {
        "success" => Some("passing"),
        "failure" | "error" => Some("failing"),
        "pending" => Some("pending"),
        _ => None,
    }
    .map(str::to_owned)
}

#[derive(Deserialize)]
struct GhView {
    number: u64,
    url: String,
    state: String,
    #[serde(rename = "isDraft", default)]
    is_draft: bool,
    #[serde(rename = "statusCheckRollup", default)]
    status_check_rollup: Vec<GhCheck>,
    #[serde(default)]
    title: String,
    #[serde(default)]
    additions: u64,
    #[serde(default)]
    deletions: u64,
}

/// A `CheckRun` has `status` and `conclusion`; a `StatusContext` (a commit status) has `state`.
#[derive(Deserialize, Default)]
#[serde(default)]
struct GhCheck {
    status: Option<String>,
    conclusion: Option<String>,
    state: Option<String>,
}

fn rollup(checks: &[GhCheck]) -> Option<String> {
    if checks.is_empty() {
        return None;
    }
    let failing = |c: &GhCheck| {
        matches!(c.conclusion.as_deref(), Some("FAILURE" | "ERROR" | "CANCELLED" | "TIMED_OUT" | "ACTION_REQUIRED" | "STARTUP_FAILURE")) || matches!(c.state.as_deref(), Some("FAILURE" | "ERROR"))
    };
    let pending = |c: &GhCheck| {
        c.status.as_deref().is_some_and(|s| s != "COMPLETED") || matches!(c.state.as_deref(), Some("PENDING" | "EXPECTED"))
    };
    let verdict = if checks.iter().any(failing) {
        "failing"
    } else if checks.iter().any(pending) {
        "pending"
    } else {
        "passing"
    };
    Some(verdict.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(state: &str, draft: bool, rollup: &str) -> String {
        format!(r#"{{"number":42,"url":"https://github.com/o/r/pull/42","state":"{state}","isDraft":{draft},"statusCheckRollup":{rollup}}}"#)
    }

    #[test]
    fn a_passing_pull_request_maps_every_field() {
        let rollup = r#"[{"__typename":"CheckRun","name":"build","status":"COMPLETED","conclusion":"SUCCESS","workflowName":"ci"},{"__typename":"StatusContext","context":"lint","state":"SUCCESS"},{"__typename":"CheckRun","name":"docs","status":"COMPLETED","conclusion":"SKIPPED"}]"#;
        assert_eq!(from_gh_json(&view("OPEN", false, rollup)), Some(PullRequest { number: 42, url: "https://github.com/o/r/pull/42".into(), state: "open".into(), draft: false, checks: Some("passing".into()), title: String::new(), additions: 0, deletions: 0 }));
    }

    #[test]
    fn states_map_to_lowercase_and_an_unknown_state_is_no_pull_request() {
        let state = |s: &str| from_gh_json(&view(s, true, "[]")).map(|p| (p.state, p.draft));
        assert_eq!(state("MERGED"), Some(("merged".into(), true)));
        assert_eq!(state("CLOSED"), Some(("closed".into(), true)));
        assert_eq!(state("DRAFT"), None);
        assert_eq!(from_gh_json("not json"), None);
    }

    #[test]
    fn no_checks_is_none() {
        assert_eq!(from_gh_json(&view("OPEN", false, "[]")).unwrap().checks, None);
        assert_eq!(from_gh_json(r#"{"number":1,"url":"u","state":"OPEN","isDraft":false}"#).unwrap().checks, None);
    }

    #[test]
    fn a_failed_check_wins_over_a_pending_one() {
        let checks = |rollup: &str| from_gh_json(&view("OPEN", false, rollup)).unwrap().checks;
        let running = r#"{"__typename":"CheckRun","status":"IN_PROGRESS","conclusion":""}"#;
        assert_eq!(checks(&format!(r#"[{running},{{"status":"COMPLETED","conclusion":"FAILURE"}}]"#)).as_deref(), Some("failing"));
        for conclusion in ["CANCELLED", "TIMED_OUT", "ACTION_REQUIRED", "ERROR"] {
            assert_eq!(checks(&format!(r#"[{{"status":"COMPLETED","conclusion":"{conclusion}"}}]"#)).as_deref(), Some("failing"), "{conclusion}");
        }
        assert_eq!(checks(r#"[{"__typename":"StatusContext","state":"FAILURE"}]"#).as_deref(), Some("failing"));
        assert_eq!(checks(r#"[{"__typename":"StatusContext","state":"ERROR"}]"#).as_deref(), Some("failing"));
    }

    #[test]
    fn a_check_that_has_not_finished_is_pending() {
        let checks = |rollup: &str| from_gh_json(&view("OPEN", false, rollup)).unwrap().checks;
        for status in ["QUEUED", "IN_PROGRESS", "PENDING", "WAITING"] {
            let done = r#"{"status":"COMPLETED","conclusion":"SUCCESS"}"#;
            assert_eq!(checks(&format!(r#"[{done},{{"status":"{status}","conclusion":""}}]"#)).as_deref(), Some("pending"), "{status}");
        }
        for state in ["PENDING", "EXPECTED"] {
            assert_eq!(checks(&format!(r#"[{{"__typename":"StatusContext","state":"{state}"}}]"#)).as_deref(), Some("pending"), "{state}");
        }
    }

    #[test]
    fn gitea_pulls_map_state_draft_and_head() {
        let list = r#"[{"number":9,"html_url":"https://g/o/r/pulls/9","state":"closed","merged":false,"title":"x","head":{"ref":"other","sha":"aa"}},
            {"number":8,"html_url":"https://g/o/r/pulls/8","state":"closed","merged":true,"title":"done","head":{"ref":"feat","sha":"bb"}},
            {"number":7,"html_url":"https://g/o/r/pulls/7","state":"open","merged":false,"title":"older","head":{"ref":"feat","sha":"cc"}}]"#;
        let pull = gitea_pull_for_branch(list, "feat").unwrap();
        assert_eq!((pull.number, pull.state.as_str(), pull.draft, pull.sha.as_str()), (8, "merged", false, "bb"));
        assert_eq!(gitea_pull_for_branch(list, "other").unwrap().state, "closed");
        assert_eq!(gitea_pull_for_branch(list, "none"), None);
        assert_eq!(gitea_pull_for_branch("{}", "feat"), None);
    }

    #[test]
    fn a_wip_title_or_a_draft_field_marks_a_gitea_draft() {
        let pull = |extra: &str| format!(r#"[{{"number":1,"html_url":"u","state":"open",{extra}"head":{{"ref":"b","sha":"s"}}}}]"#);
        assert!(gitea_pull_for_branch(&pull(r#""title":"WIP: thing","#), "b").unwrap().draft);
        assert!(gitea_pull_for_branch(&pull(r#""title":" [wip] thing","#), "b").unwrap().draft);
        assert!(gitea_pull_for_branch(&pull(r#""title":"thing","draft":true,"#), "b").unwrap().draft);
        assert!(!gitea_pull_for_branch(&pull(r#""title":"wipe it","#), "b").unwrap().draft);
    }

    #[test]
    fn gitea_checks_come_from_the_combined_status() {
        let status = |state: &str, statuses: &str| format!(r#"{{"state":"{state}","statuses":{statuses}}}"#);
        assert_eq!(gitea_checks(&status("success", r#"[{"status":"success"}]"#)).as_deref(), Some("passing"));
        assert_eq!(gitea_checks(&status("failure", r#"[{"status":"failure"}]"#)).as_deref(), Some("failing"));
        assert_eq!(gitea_checks(&status("error", r#"[{"status":"error"}]"#)).as_deref(), Some("failing"));
        assert_eq!(gitea_checks(&status("pending", r#"[{"status":"pending"}]"#)).as_deref(), Some("pending"));
        assert_eq!(gitea_checks(&status("pending", "[]")), None, "Gitea reports pending for a commit with no statuses");
        assert_eq!(gitea_checks("not json"), None);
    }
}
