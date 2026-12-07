//! Session tags follow the task tag rules: trimmed, compared case-insensitively, the first
//! spelling kept, at most 40 characters, no commas.

use crate::SessionError;

/// Tags to add, then tags to remove, in one update.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TagChanges {
    pub add: Vec<String>,
    pub remove: Vec<String>,
}

fn same(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

/// Checks every tag and drops repeats, keeping the first spelling.
pub fn check(tags: &[String]) -> Result<Vec<String>, SessionError> {
    for tag in tags {
        ktrlr_kernel::tags::validate(tag).map_err(|e| SessionError::Invalid(e.to_string()))?;
    }
    Ok(ktrlr_kernel::tags::normalize(tags))
}

/// `current` with `add` joined and `remove` taken out, in that order. A tag already there keeps
/// its spelling and a tag that is not there is ignored.
pub fn apply(current: &[String], add: &[String], remove: &[String]) -> Result<Vec<String>, SessionError> {
    let mut tags = current.to_vec();
    for tag in check(add)? {
        if !tags.iter().any(|t| same(t, &tag)) {
            tags.push(tag);
        }
    }
    for tag in remove {
        tags.retain(|t| !same(t, tag));
    }
    Ok(tags)
}

/// Whether the session's tags include every wanted tag.
pub fn has_all(tags: &[String], wanted: &[String]) -> bool {
    wanted.iter().all(|w| tags.iter().any(|t| same(t, w)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn adds_keep_the_first_spelling_and_removes_ignore_case() {
        let tags = apply(&v(&["Bug"]), &v(&[" bug ", "ui", "UI"]), &[]).unwrap();
        assert_eq!(tags, v(&["Bug", "ui"]));
        assert_eq!(apply(&tags, &[], &v(&["BUG", "nope"])).unwrap(), v(&["ui"]));
    }

    #[test]
    fn bad_tags_are_refused() {
        for bad in ["", "a,b", &"x".repeat(41)] {
            assert!(matches!(apply(&[], &v(&[bad]), &[]), Err(SessionError::Invalid(_))), "{bad:?}");
        }
    }

    #[test]
    fn has_all_ignores_case() {
        assert!(has_all(&v(&["Bug", "ui"]), &v(&["bug", "UI"])));
        assert!(!has_all(&v(&["Bug"]), &v(&["bug", "ui"])));
        assert!(has_all(&v(&["a"]), &[]));
    }
}
