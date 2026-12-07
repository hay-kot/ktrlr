//! Handing an inbox item to an agent: what Start session prefills in the New Session dialog, and the text Send to session types.

use super::Item;
use super::header::container_line;
use crate::new_session::Prefill;
use crate::run_view::text;

/// The most of an item's body a prompt or a send carries. The link has the rest.
const SUMMARY_MAX: usize = 600;

/// How a prompt or a picker names an item: `repo #num`, else its title.
pub fn item_label(item: &Item) -> String {
    let place = container_line(item);
    if place.is_empty() {
        item.title.clone()
    } else {
        place
    }
}

/// The repository to preselect: the item's remote when its link shows where the repository lives (a GitHub Enterprise host
/// as much as github.com), else `owner/repo`, which a listed repository matches by its label.
fn repo_of(item: &Item) -> Option<String> {
    let repo = text(&item.payload, "repo").trim_matches('/');
    if repo.is_empty() {
        return None;
    }
    let marker = format!("/{repo}/");
    Some(match item.url.find(&marker) {
        Some(at) if item.url.starts_with("https://") => {
            format!("{}.git", &item.url[..at + marker.len() - 1])
        }
        _ => repo.to_owned(),
    })
}

/// The first part of a body, without the HTML comments PR templates leave, cut at a word near `SUMMARY_MAX`.
pub fn summary(body: &str) -> String {
    let mut plain = String::new();
    let mut rest = body;
    while let Some(start) = rest.find("<!--") {
        plain.push_str(&rest[..start]);
        rest = rest[start..]
            .find("-->")
            .map_or("", |end| &rest[start + end + 3..]);
    }
    plain.push_str(rest);
    let lines: Vec<&str> = plain.lines().map(str::trim_end).collect();
    let mut joined = lines.join("\n");
    while joined.contains("\n\n\n") {
        joined = joined.replace("\n\n\n", "\n\n");
    }
    let joined = joined.trim();
    if joined.chars().count() <= SUMMARY_MAX {
        return joined.to_owned();
    }
    let cut: String = joined.chars().take(SUMMARY_MAX).collect();
    let at_word = cut
        .rfind(char::is_whitespace)
        .filter(|&i| i > SUMMARY_MAX / 2)
        .map_or(cut.as_str(), |i| &cut[..i]);
    format!("{}\u{2026}", at_word.trim_end())
}

/// What a person reads in an agent's first message or a send: the item's kind and place, its title, its link and a summary of its body.
pub fn item_text(item: &Item) -> String {
    let kind = match item.kind.as_str() {
        "pr" => "Pull request",
        "issue" => "Issue",
        _ => "Inbox item",
    };
    let place = container_line(item);
    let head = if place.is_empty() {
        format!("{kind}: {}", item.title)
    } else {
        format!("{kind} {place}: {}", item.title)
    };
    let mut out = head;
    if !item.url.is_empty() {
        out.push('\n');
        out.push_str(&item.url);
    }
    let summary = summary(text(&item.payload, "body"));
    if !summary.is_empty() {
        out.push_str("\n\n");
        out.push_str(&summary);
    }
    out
}

/// Start session's New Session dialog: the item's repository, its head branch for a pull request, a name from its title and a
/// prompt that carries the item. The session records the item it came from.
pub fn session_prefill(item: &Item) -> Prefill {
    let branch = (item.kind == "pr")
        .then(|| text(&item.payload, "branch").trim().to_owned())
        .filter(|b| !b.is_empty());
    Prefill {
        repo: repo_of(item),
        name: crate::new_session::name_for(&item.title),
        prompt: item_text(item),
        branch,
        source_item: Some((item.id.clone(), item_label(item))),
    }
}

#[cfg(test)]
mod tests {
    use super::{item_text, session_prefill, summary};
    use crate::inbox_view::Item;
    use serde_json::{Value, json};

    fn item(kind: &str, payload: Value) -> Item {
        Item {
            id: "local/i-1a2b3c4d".into(),
            title: "Fix the login redirect".into(),
            url: "https://github.com/acme/api/pull/412".into(),
            kind: kind.into(),
            state: "open".into(),
            last_event_at: 0,
            unread: false,
            archived_at: None,
            archived_reason: None,
            tags: Vec::new(),
            payload,
        }
    }

    #[test]
    fn a_pull_request_prefills_its_repo_head_branch_name_prompt_and_item() {
        let pr = item(
            "pr",
            json!({"repo": "acme/api", "num": 412, "branch": "fix/login", "body": "Users land on /home.\n\n<!-- template -->\nSteps below."}),
        );
        let prefill = session_prefill(&pr);
        assert_eq!(
            prefill.repo.as_deref(),
            Some("https://github.com/acme/api.git"),
            "the remote from the item's link"
        );
        assert_eq!(prefill.branch.as_deref(), Some("fix/login"));
        assert_eq!(prefill.name, "fix-the-login-redirect");
        assert_eq!(
            prefill.prompt,
            "Pull request acme/api #412: Fix the login redirect\nhttps://github.com/acme/api/pull/412\n\nUsers land on /home.\n\nSteps below."
        );
        assert_eq!(
            prefill.source_item,
            Some(("local/i-1a2b3c4d".into(), "acme/api #412".into()))
        );
    }

    #[test]
    fn an_issue_has_no_branch_and_an_item_without_a_repo_preselects_nothing() {
        let issue = item(
            "issue",
            json!({"repo": "acme/api", "num": 7, "branch": "ignored"}),
        );
        assert_eq!(session_prefill(&issue).branch, None);
        let bare = Item {
            url: String::new(),
            ..item("pr", json!({}))
        };
        let prefill = session_prefill(&bare);
        assert_eq!((prefill.repo, prefill.branch), (None, None));
        assert_eq!(item_text(&bare), "Pull request: Fix the login redirect");
    }

    #[test]
    fn a_link_that_does_not_show_the_repo_falls_back_to_owner_and_repo() {
        let odd = Item {
            url: "https://example.com/x".into(),
            ..item("pr", json!({"repo": "acme/api"}))
        };
        assert_eq!(session_prefill(&odd).repo.as_deref(), Some("acme/api"));
    }

    #[test]
    fn a_long_body_is_cut_at_a_word_and_marked() {
        let long = "word ".repeat(400);
        let cut = summary(&long);
        assert!(
            cut.ends_with("word\u{2026}") && cut.chars().count() <= 601,
            "{cut}"
        );
        assert_eq!(summary("<!-- only a template -->"), "");
        assert_eq!(summary("a <!-- unterminated"), "a");
    }
}
