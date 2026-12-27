//! What a GitHub search asks about each item, and the mapping of the items it returns to messages. `github_client` sends the
//! searches; nothing here starts a process.

use std::str::FromStr;

use serde_json::{Value, json};

pub const DEFAULT_HOST: &str = "github.com";

/// What a search asks of each item it returns: an alias's `nodes { ... }` selection.
pub const NODE_FIELDS: &str = "__typename
      ... on PullRequest {
        number title url state body isDraft updatedAt additions deletions headRefName reviewDecision
        author { login }
        repository { nameWithOwner }
        labels(first: 20) { nodes { name } }
        commits(last: 1) { nodes { commit { statusCheckRollup { state } } } }
      }
      ... on Issue {
        number title url state body updatedAt
        author { login }
        repository { nameWithOwner }
        labels(first: 20) { nodes { name } }
      }";

/// The items among a search's `nodes`. A node of another type (a search can return others), a null node (one the token may not
/// read, such as a pull request in an organization that enforces SAML SSO) and a node missing its number or repository are skipped.
pub fn parse_nodes(nodes: &[Value]) -> Vec<Value> {
    nodes.iter().filter_map(message).collect()
}

/// The message of one item, or None for a node that is none.
pub fn message(node: &Value) -> Option<Value> {
    let kind = match node["__typename"].as_str()? {
        "PullRequest" => "pr",
        "Issue" => "issue",
        _ => return None,
    };
    let num = node["number"].as_u64()?;
    let repo = node.pointer("/repository/nameWithOwner")?.as_str()?;
    let title = node["title"].as_str().unwrap_or_default();
    let url = node["url"].as_str().unwrap_or_default();
    let state = node["state"].as_str().unwrap_or("open").to_lowercase();
    let updated = node["updatedAt"].as_str().unwrap_or_default();
    let labels: Vec<&str> = node.pointer("/labels/nodes").and_then(Value::as_array).into_iter().flatten().filter_map(|label| label["name"].as_str()).collect();
    let is_pr = kind == "pr";
    Some(json!({
        "id": format!("{repo}#{num}"),
        "kind": kind,
        "repo": repo,
        "num": num,
        "title": title,
        "author": node.pointer("/author/login").and_then(Value::as_str).unwrap_or_default(),
        "state": state,
        "updatedAt": updated,
        "labels": labels,
        "branch": node["headRefName"].as_str().unwrap_or_default(),
        "ci": if is_pr { ci(node) } else { "none" },
        "review": if is_pr { review(node) } else { "open" },
        "additions": node["additions"].as_u64().unwrap_or(0),
        "deletions": node["deletions"].as_u64().unwrap_or(0),
        "url": url,
        "body": body(node),
    }))
}

/// The longest description an item keeps: a list read carries every item's body.
const BODY_LIMIT: usize = 6000;

fn body(node: &Value) -> String {
    node["body"].as_str().unwrap_or_default().chars().take(BODY_LIMIT).collect()
}

fn ci(node: &Value) -> &'static str {
    match node.pointer("/commits/nodes/0/commit/statusCheckRollup/state").and_then(Value::as_str) {
        Some("SUCCESS") => "passing",
        Some("FAILURE" | "ERROR") => "failing",
        Some("PENDING" | "EXPECTED") => "pending",
        _ => "none",
    }
}

fn review(node: &Value) -> &'static str {
    if node["isDraft"].as_bool() == Some(true) {
        return "draft";
    }
    match node["reviewDecision"].as_str() {
        Some("APPROVED") => "approved",
        Some("CHANGES_REQUESTED") => "changes_requested",
        Some("REVIEW_REQUIRED") => "review_required",
        _ => "open",
    }
}

/// 0 for a time that does not parse: the store then stamps the item with the time it was seen.
pub fn millis(rfc3339: &str) -> i64 {
    jiff::Timestamp::from_str(rfc3339).map_or(0, |at| at.as_millisecond())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer() -> String {
        json!({"data": {"search": {"nodes": [
            {"__typename": "PullRequest", "number": 7, "title": "Add inbox", "url": "https://github.com/acme/app/pull/7", "state": "OPEN", "isDraft": false, "updatedAt": "2026-12-05T10:00:00Z",
             "additions": 12, "deletions": 3, "headRefName": "feat/inbox", "reviewDecision": "APPROVED", "author": {"login": "hay"}, "repository": {"nameWithOwner": "acme/app"},
             "body": "## Why\n\n- one", "labels": {"nodes": [{"name": "bug"}]}, "commits": {"nodes": [{"commit": {"statusCheckRollup": {"state": "SUCCESS"}}}]}},
            {"__typename": "PullRequest", "number": 8, "title": "Merged", "url": "u", "state": "MERGED", "isDraft": true, "updatedAt": "2026-12-05T11:00:00Z", "author": null, "repository": {"nameWithOwner": "acme/app"}, "commits": {"nodes": [{"commit": {"statusCheckRollup": null}}]}},
            {"__typename": "Issue", "number": 9, "title": "A bug", "url": "i", "state": "CLOSED", "updatedAt": "2026-12-05T12:00:00Z", "author": {"login": "x"}, "repository": {"nameWithOwner": "acme/lib"}, "labels": {"nodes": []}},
            {"__typename": "Repository"},
            {}
        ]}}})
        .to_string()
    }

    #[test]
    fn a_search_answer_becomes_items_with_hives_fields() {
        let root: Value = serde_json::from_str(&answer()).unwrap();
        let items = parse_nodes(root["data"]["search"]["nodes"].as_array().unwrap());
        assert_eq!(items.len(), 3, "other node types are skipped");
        let pr = &items[0];
        assert_eq!(
            *pr,
            json!({"id": "acme/app#7", "kind": "pr", "repo": "acme/app", "num": 7, "title": "Add inbox", "author": "hay", "state": "open", "updatedAt": "2026-12-05T10:00:00Z", "labels": ["bug"], "branch": "feat/inbox",
                   "ci": "passing", "review": "approved", "additions": 12, "deletions": 3, "url": "https://github.com/acme/app/pull/7", "body": "## Why\n\n- one"})
        );
        let merged = &items[1];
        assert_eq!((merged["state"].as_str(), merged["review"].as_str(), merged["ci"].as_str(), merged["author"].as_str()), (Some("merged"), Some("draft"), Some("none"), Some("")));
        let issue = &items[2];
        assert_eq!((issue["kind"].as_str(), issue["state"].as_str(), issue["ci"].as_str(), issue["review"].as_str()), (Some("issue"), Some("closed"), Some("none"), Some("open")));
    }

    #[test]
    fn check_states_map_to_ci_and_review_decisions_to_review() {
        let pr = |rollup: &str, decision: &str| json!({"commits": {"nodes": [{"commit": {"statusCheckRollup": {"state": rollup}}}]}, "reviewDecision": decision});
        let pairs = [("FAILURE", "failing"), ("ERROR", "failing"), ("PENDING", "pending"), ("EXPECTED", "pending"), ("SUCCESS", "passing"), ("WHATEVER", "none")];
        for (state, expect) in pairs {
            assert_eq!(ci(&pr(state, "")), expect, "{state}");
        }
        for (decision, expect) in [("CHANGES_REQUESTED", "changes_requested"), ("REVIEW_REQUIRED", "review_required"), ("", "open")] {
            assert_eq!(review(&pr("SUCCESS", decision)), expect, "{decision}");
        }
    }

    #[test]
    fn a_node_forbidden_by_saml_is_skipped_and_the_rest_of_the_answer_counts() {
        let pr = json!({"__typename": "PullRequest", "number": 7, "title": "Open", "url": "u", "state": "OPEN", "updatedAt": "2026-12-05T10:00:00Z", "repository": {"nameWithOwner": "acme/app"}});
        let nodes = [pr, Value::Null];
        assert_eq!(parse_nodes(&nodes).iter().map(|item| item["id"].as_str().unwrap()).collect::<Vec<_>>(), ["acme/app#7"]);
    }
}
