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
    /// `mergeable`, `conflicting` or `unknown` while the forge works it out; None when the forge does not say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mergeable: Option<String>,
    /// The head commit, so a new push tells apart a check that failed again.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub head: String,
    /// Reviews submitted on the pull request, so new ones show.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub reviews: u64,
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

/// Maps a GitHub GraphQL `PullRequest` node with `number url state isDraft title additions deletions` and its last commit's
/// `statusCheckRollup { state }`. GitHub rolls the checks up itself: a failed, cancelled or timed-out check is a failure, and one
/// still running is pending. None when the node is not that shape or its state is unknown.
pub fn from_graphql(node: &serde_json::Value) -> Option<PullRequest> {
    let state = match node["state"].as_str()? {
        "OPEN" => "open",
        "MERGED" => "merged",
        "CLOSED" => "closed",
        _ => return None,
    };
    let checks = match node.pointer("/commits/nodes/0/commit/statusCheckRollup/state").and_then(serde_json::Value::as_str) {
        Some("SUCCESS") => Some("passing"),
        Some("FAILURE" | "ERROR") => Some("failing"),
        Some("PENDING" | "EXPECTED") => Some("pending"),
        _ => None,
    };
    Some(PullRequest {
        number: node["number"].as_u64()?,
        url: node["url"].as_str().unwrap_or_default().to_owned(),
        state: state.to_owned(),
        draft: node["isDraft"].as_bool().unwrap_or(false),
        checks: checks.map(str::to_owned),
        title: node["title"].as_str().unwrap_or_default().to_owned(),
        additions: node["additions"].as_u64().unwrap_or(0),
        deletions: node["deletions"].as_u64().unwrap_or(0),
        mergeable: node["mergeable"].as_str().map(str::to_lowercase),
        head: node["headRefOid"].as_str().unwrap_or_default().to_owned(),
        reviews: node.pointer("/reviews/totalCount").and_then(serde_json::Value::as_u64).unwrap_or(0),
    })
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
        PullRequest {
            number: self.number,
            url: self.url,
            state: self.state,
            draft: self.draft,
            checks,
            title: self.title,
            additions: self.additions,
            deletions: self.deletions,
            mergeable: None,
            head: self.sha,
            reviews: 0,
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn node(state: &str, rollup: serde_json::Value) -> serde_json::Value {
        serde_json::json!({"number": 42, "url": "https://github.com/o/r/pull/42", "state": state, "isDraft": true, "title": "Fix it", "additions": 3, "deletions": 1,
            "commits": {"nodes": [{"commit": {"statusCheckRollup": rollup}}]}})
    }

    #[test]
    fn a_graphql_pull_request_maps_every_field() {
        let pr = from_graphql(&node("OPEN", serde_json::json!({"state": "SUCCESS"})));
        assert_eq!(
            pr,
            Some(PullRequest {
                number: 42,
                url: "https://github.com/o/r/pull/42".into(),
                state: "open".into(),
                draft: true,
                checks: Some("passing".into()),
                title: "Fix it".into(),
                additions: 3,
                deletions: 1,
                mergeable: None,
                head: String::new(),
                reviews: 0
            })
        );
    }

    #[test]
    fn mergeable_head_and_review_count_map_when_github_sends_them() {
        let mut n = node("OPEN", serde_json::Value::Null);
        n["mergeable"] = "CONFLICTING".into();
        n["headRefOid"] = "abc".into();
        n["reviews"] = serde_json::json!({"totalCount": 2});
        let pr = from_graphql(&n).unwrap();
        assert_eq!((pr.mergeable.as_deref(), pr.head.as_str(), pr.reviews), (Some("conflicting"), "abc", 2));
    }

    #[test]
    fn states_map_to_lowercase_and_an_unknown_state_is_no_pull_request() {
        let state = |s: &str| from_graphql(&node(s, serde_json::Value::Null)).map(|p| p.state);
        assert_eq!(state("MERGED").as_deref(), Some("merged"));
        assert_eq!(state("CLOSED").as_deref(), Some("closed"));
        assert_eq!(state("DRAFT"), None);
        assert_eq!(from_graphql(&serde_json::json!({"state": "OPEN"})), None, "no number");
    }

    #[test]
    fn the_check_rollup_maps_to_passing_failing_or_pending_and_no_rollup_is_none() {
        let checks = |rollup: serde_json::Value| from_graphql(&node("OPEN", rollup)).unwrap().checks;
        for (state, want) in [("SUCCESS", Some("passing")), ("FAILURE", Some("failing")), ("ERROR", Some("failing")), ("PENDING", Some("pending")), ("EXPECTED", Some("pending"))] {
            assert_eq!(checks(serde_json::json!({"state": state})).as_deref(), want, "{state}");
        }
        assert_eq!(checks(serde_json::Value::Null), None);
        assert_eq!(from_graphql(&serde_json::json!({"number": 1, "state": "OPEN", "commits": {"nodes": []}})).unwrap().checks, None);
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
