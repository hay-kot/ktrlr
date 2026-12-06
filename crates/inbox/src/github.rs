//! GitHub search through `gh api graphql`: the query to send and the mapping of its answer to items.
//! The daemon runs `gh`; nothing here starts a process.

use std::str::FromStr;

use serde_json::{Value, json};

use crate::Observation;

pub const DEFAULT_HOST: &str = "github.com";

/// The GraphQL document. `$q` is the search text and `$first` the page size; one page is all a source reads.
pub const SEARCH_QUERY: &str = "query($q: String!, $first: Int!) {
  search(query: $q, type: ISSUE, first: $first) {
    nodes {
      __typename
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
      }
    }
  }
}";

/// The `gh` arguments of one search. `host` is the account's host, None for github.com.
pub fn search_args(query: &str, limit: usize, host: Option<&str>) -> Vec<String> {
    let mut args = vec!["api".to_owned(), "graphql".to_owned()];
    if let Some(host) = host {
        args.extend(["--hostname".to_owned(), host.to_owned()]);
    }
    args.extend(["-f".to_owned(), format!("query={SEARCH_QUERY}"), "-f".to_owned(), format!("q={query}"), "-F".to_owned(), format!("first={limit}")]);
    args
}

/// A pull request or issue as `gh` can look it up: the parts of a key `owner/repo#7`. None for a key of another shape, or one whose
/// owner or repository holds a character GitHub does not allow (the lookup puts them into a GraphQL string).
pub fn parse_key(key_id: &str) -> Option<(&str, &str, u64)> {
    let (repo, number) = key_id.rsplit_once('#')?;
    let (owner, name) = repo.split_once('/')?;
    let plain = |part: &str| !part.is_empty() && part.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    (plain(owner) && plain(name)).then_some(())?;
    Some((owner, name, number.parse().ok()?))
}

/// The `gh` arguments of one lookup of the state of several items, by alias `a0`, `a1`, ... in the order of `refs`.
pub fn lookup_args(refs: &[(&str, &str, u64)], host: Option<&str>) -> Vec<String> {
    let fields: String = refs
        .iter()
        .enumerate()
        .map(|(index, (owner, name, number))| format!("a{index}: repository(owner: \"{owner}\", name: \"{name}\") {{ issueOrPullRequest(number: {number}) {{ ... on PullRequest {{ state }} ... on Issue {{ state }} }} }} "))
        .collect();
    let mut args = vec!["api".to_owned(), "graphql".to_owned()];
    if let Some(host) = host {
        args.extend(["--hostname".to_owned(), host.to_owned()]);
    }
    args.extend(["-f".to_owned(), format!("query=query {{ {fields}}}")]);
    args
}

/// Whether `answer` is a GraphQL answer with a `data` object, whatever errors come with it.
pub fn has_data(answer: &str) -> bool {
    serde_json::from_str::<Value>(answer).is_ok_and(|root| root.get("data").is_some_and(Value::is_object))
}

/// The lowercase state of each of `count` looked-up items, None for one the answer has no state for (deleted, or no access). An
/// answer with no `data` at all is an error: nothing is known.
pub fn parse_lookup(answer: &str, count: usize) -> Result<Vec<Option<String>>, String> {
    let root: Value = serde_json::from_str(answer).map_err(|e| format!("gh printed something else than JSON: {e}"))?;
    let Some(data) = root.get("data").filter(|data| data.is_object()) else {
        return Err(root.pointer("/errors/0/message").and_then(Value::as_str).unwrap_or("the answer has no data").to_owned());
    };
    Ok((0..count).map(|index| data.pointer(&format!("/a{index}/issueOrPullRequest/state")).and_then(Value::as_str).map(str::to_lowercase)).collect())
}

/// The items in a search answer. A node of another type (a search can return others) and a node missing its number or repository are skipped.
/// An answer that carries GraphQL errors and no data is an error.
pub fn parse_search(answer: &str, scope: &str) -> Result<Vec<Observation>, String> {
    let root: Value = serde_json::from_str(answer).map_err(|e| format!("gh printed something else than JSON: {e}"))?;
    let nodes = match root.pointer("/data/search/nodes").and_then(Value::as_array) {
        Some(nodes) => nodes,
        None => {
            let message = root.pointer("/errors/0/message").and_then(Value::as_str).unwrap_or("the answer has no search results");
            return Err(message.to_owned());
        }
    };
    Ok(nodes.iter().filter_map(|node| observation(node, scope)).collect())
}

fn observation(node: &Value, scope: &str) -> Option<Observation> {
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
    let id = format!("{repo}#{num}");
    let payload = json!({
        "id": id,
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
    });
    Some(Observation { key_kind: "github".into(), key_scope: scope.to_owned(), key_id: id, title: title.to_owned(), url: url.to_owned(), kind: kind.to_owned(), state, updated_at: millis(updated), payload })
}

/// The longest description an item keeps: a list read carries every item's payload.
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
        let items = parse_search(&answer(), "github.com").unwrap();
        assert_eq!(items.len(), 3, "other node types are skipped");
        let pr = &items[0];
        assert_eq!((pr.key_kind.as_str(), pr.key_scope.as_str(), pr.key_id.as_str(), pr.kind.as_str(), pr.state.as_str()), ("github", "github.com", "acme/app#7", "pr", "open"));
        assert_eq!(pr.updated_at, 1_796_464_800_000);
        assert_eq!(
            pr.payload,
            json!({"id": "acme/app#7", "kind": "pr", "repo": "acme/app", "num": 7, "title": "Add inbox", "author": "hay", "state": "open", "updatedAt": "2026-12-05T10:00:00Z", "labels": ["bug"], "branch": "feat/inbox",
                   "ci": "passing", "review": "approved", "additions": 12, "deletions": 3, "url": "https://github.com/acme/app/pull/7", "body": "## Why\n\n- one"})
        );
        let merged = &items[1];
        assert_eq!((merged.state.as_str(), merged.payload["review"].as_str(), merged.payload["ci"].as_str(), merged.payload["author"].as_str()), ("merged", Some("draft"), Some("none"), Some("")));
        let issue = &items[2];
        assert_eq!((issue.kind.as_str(), issue.state.as_str(), issue.payload["ci"].as_str(), issue.payload["review"].as_str()), ("issue", "closed", Some("none"), Some("open")));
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
    fn an_answer_with_errors_and_no_data_is_an_error_with_the_message() {
        let error = parse_search(&json!({"errors": [{"message": "Bad credentials"}]}).to_string(), "github.com").unwrap_err();
        assert_eq!(error, "Bad credentials");
        assert!(parse_search("not json", "github.com").is_err());
    }

    #[test]
    fn a_lookup_names_each_item_by_alias_and_reads_the_states_back() {
        assert_eq!(parse_key("acme/app#7"), Some(("acme", "app", 7)));
        assert_eq!(parse_key("acme/app#x"), None);
        assert_eq!(parse_key("acme/a\"pp#7"), None, "no quote reaches the query");
        let args = lookup_args(&[("acme", "app", 7), ("acme", "lib", 9)], Some("git.example.com"));
        assert_eq!(&args[..4], ["api", "graphql", "--hostname", "git.example.com"]);
        let query = args.last().unwrap();
        assert!(query.contains("a0: repository(owner: \"acme\", name: \"app\") { issueOrPullRequest(number: 7)") && query.contains("a1: repository(owner: \"acme\", name: \"lib\")"), "{query}");
        let answer = json!({"data": {"a0": {"issueOrPullRequest": {"state": "MERGED"}}, "a1": null}, "errors": [{"message": "not found"}]}).to_string();
        assert_eq!(parse_lookup(&answer, 2).unwrap(), [Some("merged".to_owned()), None]);
        assert_eq!(parse_lookup(&json!({"errors": [{"message": "Bad credentials"}]}).to_string(), 1).unwrap_err(), "Bad credentials");
    }

    #[test]
    fn a_node_forbidden_by_saml_is_skipped_and_the_rest_of_the_answer_counts() {
        let pr = json!({"__typename": "PullRequest", "number": 7, "title": "Open", "url": "u", "state": "OPEN", "updatedAt": "2026-12-05T10:00:00Z", "repository": {"nameWithOwner": "acme/app"}});
        let answer = json!({"data": {"search": {"nodes": [pr, null]}},
            "errors": [{"type": "FORBIDDEN", "path": ["search", "nodes", 1], "extensions": {"saml_failure": true}, "message": "Resource protected by organization SAML enforcement."}]})
        .to_string();
        assert!(has_data(&answer));
        assert_eq!(parse_search(&answer, "github.com").unwrap().iter().map(|item| item.key_id.as_str()).collect::<Vec<_>>(), ["acme/app#7"]);
        assert!(!has_data(&json!({"errors": [{"message": "Bad credentials"}]}).to_string()));
        assert!(!has_data(&json!({"data": null, "errors": []}).to_string()));
        assert!(!has_data("gh: not json"));
    }

    #[test]
    fn the_arguments_name_the_host_only_for_an_enterprise_server() {
        let plain = search_args("is:pr", 25, None);
        assert_eq!(&plain[..2], ["api", "graphql"]);
        assert!(plain.contains(&"q=is:pr".to_owned()) && plain.contains(&"first=25".to_owned()) && !plain.contains(&"--hostname".to_owned()));
        let enterprise = search_args("is:pr", 25, Some("git.example.com"));
        assert_eq!(&enterprise[2..4], ["--hostname", "git.example.com"]);
    }
}
