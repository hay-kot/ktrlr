//! The short phrase a session row shows for its checkout's git state. The daemon's `git.next` decides which step is due
//! (AGENTS.md, "Where code goes"); this only words it.

use serde_json::Value;

/// "uncommitted", "3 to push" or "2 behind main" from a session's `git` record. None when nothing is due, and when
/// `next` is missing: an older daemon, so the state is unknown and the row says nothing.
pub fn git_mark(git: &Value) -> Option<String> {
    let count = |key: &str| git[key].as_u64().filter(|n| *n > 0);
    match git["next"].as_str()? {
        "commit" => Some("uncommitted".to_owned()),
        "push" => Some(with_count(count("ahead").or_else(|| count("ahead_base")), "to push")),
        "catch_up" => {
            // Behind its own remote branch wins: that is the nearer thing to catch up with.
            let (n, target) = match count("behind") {
                Some(n) => (Some(n), "origin"),
                None => (count("behind_base"), git["base"].as_str().filter(|b| !b.is_empty()).unwrap_or("main")),
            };
            Some(with_count(n, &format!("behind {target}")))
        }
        _ => None,
    }
}

fn with_count(count: Option<u64>, phrase: &str) -> String {
    match count {
        Some(n) => format!("{n} {phrase}"),
        None => phrase.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::git_mark;
    use serde_json::{Value, json};

    #[test]
    fn each_next_step_has_its_phrase() {
        assert_eq!(git_mark(&json!({"next": "commit", "dirty": 3})).as_deref(), Some("uncommitted"));
        assert_eq!(git_mark(&json!({"next": "push", "ahead": 3})).as_deref(), Some("3 to push"));
        assert_eq!(git_mark(&json!({"next": "catch_up", "behind_base": 2, "base": "main"})).as_deref(), Some("2 behind main"));
        assert_eq!(git_mark(&json!({"next": "up_to_date"})), None);
    }

    #[test]
    fn a_missing_or_unknown_next_says_nothing() {
        assert_eq!(git_mark(&json!({"dirty": 4, "ahead": 2})), None);
        assert_eq!(git_mark(&Value::Null), None);
        assert_eq!(git_mark(&json!({"next": "later"})), None);
    }

    #[test]
    fn push_falls_back_to_the_base_count_without_an_upstream() {
        assert_eq!(git_mark(&json!({"next": "push", "ahead": null, "ahead_base": 4})).as_deref(), Some("4 to push"));
        assert_eq!(git_mark(&json!({"next": "push", "ahead": 0, "ahead_base": 4})).as_deref(), Some("4 to push"));
    }

    #[test]
    fn catch_up_names_origin_when_the_upstream_moved_else_the_base() {
        assert_eq!(git_mark(&json!({"next": "catch_up", "behind": 1, "behind_base": 5, "base": "trunk"})).as_deref(), Some("1 behind origin"));
        assert_eq!(git_mark(&json!({"next": "catch_up", "behind": 0, "behind_base": 5, "base": "trunk"})).as_deref(), Some("5 behind trunk"));
        assert_eq!(git_mark(&json!({"next": "catch_up", "behind_base": 5})).as_deref(), Some("5 behind main"));
    }

    #[test]
    fn a_zero_count_drops_the_number() {
        assert_eq!(git_mark(&json!({"next": "push", "ahead": 0, "ahead_base": 0})).as_deref(), Some("to push"));
        assert_eq!(git_mark(&json!({"next": "catch_up", "behind": 0, "behind_base": 0, "base": "main"})).as_deref(), Some("behind main"));
    }
}
