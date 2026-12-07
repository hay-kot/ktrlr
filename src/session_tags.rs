//! A session's tags as the app handles them: text and lists to tags, the
//! change one save makes, and the row's tag glyph. The Edit dialog
//! (`item_edit.rs`) and `session.tags` use them.

/// What saving changes: the tags to add, then the tags to remove.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TagChange {
    pub add: Vec<String>,
    pub remove: Vec<String>,
}

impl TagChange {
    pub fn is_empty(&self) -> bool {
        self.add.is_empty() && self.remove.is_empty()
    }
}

/// The tags typed in the field: split at commas, trimmed, empty ones and case-insensitive repeats dropped.
pub fn parse_tags(text: &str) -> Vec<String> {
    let mut tags: Vec<String> = Vec::new();
    for tag in text.split(',').map(str::trim).filter(|t| !t.is_empty()) {
        if !tags.iter().any(|t| t.to_lowercase() == tag.to_lowercase()) {
            tags.push(tag.to_owned());
        }
    }
    tags
}

/// What turns `current` into `typed`. A tag that differs only in case is the same tag, so it is kept as it is.
pub fn diff(current: &[String], typed: &[String]) -> TagChange {
    let has =
        |list: &[String], tag: &str| list.iter().any(|t| t.to_lowercase() == tag.to_lowercase());
    TagChange {
        add: typed.iter().filter(|t| !has(current, t)).cloned().collect(),
        remove: current.iter().filter(|t| !has(typed, t)).cloned().collect(),
    }
}

/// The tags in a session record's `tags` field.
pub fn tags_of(value: &serde_json::Value) -> Vec<String> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|t| t.as_str().map(str::to_owned))
        .collect()
}

/// How a session row's tag glyph looks: faded with no tooltip when the session has no tags.
#[derive(Debug, PartialEq, Eq)]
pub struct TagMark {
    pub shown: bool,
    pub tooltip: Option<String>,
}

pub fn tag_mark(tags: &[String]) -> TagMark {
    if tags.is_empty() {
        return TagMark {
            shown: false,
            tooltip: None,
        };
    }
    TagMark {
        shown: true,
        tooltip: Some(format!("Tags: {}", tags.join(", "))),
    }
}

#[cfg(test)]
mod tests {
    use super::{TagChange, TagMark, diff, parse_tags, tag_mark, tags_of};

    fn v(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn typed_text_is_split_trimmed_and_deduplicated_ignoring_case() {
        assert_eq!(parse_tags(" Bug ,ui,, bug ,"), v(&["Bug", "ui"]));
        assert!(parse_tags("  ").is_empty());
    }

    #[test]
    fn saving_adds_new_tags_removes_missing_ones_and_leaves_a_recased_one() {
        assert_eq!(
            diff(&v(&["Bug", "ui"]), &v(&["bug", "release"])),
            TagChange {
                add: v(&["release"]),
                remove: v(&["ui"])
            }
        );
        assert!(diff(&v(&["a"]), &v(&["A"])).is_empty());
        assert_eq!(
            diff(&[], &v(&["a", "b"])),
            TagChange {
                add: v(&["a", "b"]),
                remove: vec![]
            }
        );
        assert_eq!(
            diff(&v(&["a"]), &[]),
            TagChange {
                add: vec![],
                remove: v(&["a"])
            }
        );
    }

    #[test]
    fn the_glyph_lists_the_tags_and_fades_when_there_are_none() {
        assert_eq!(
            tag_mark(&v(&["a", "b"])),
            TagMark {
                shown: true,
                tooltip: Some("Tags: a, b".into())
            }
        );
        assert_eq!(
            tag_mark(&[]),
            TagMark {
                shown: false,
                tooltip: None
            }
        );
    }

    #[test]
    fn a_record_without_tags_has_none() {
        assert!(tags_of(&serde_json::json!({"id": "s"})["tags"]).is_empty());
        assert_eq!(tags_of(&serde_json::json!(["a", "b"])), v(&["a", "b"]));
    }
}
