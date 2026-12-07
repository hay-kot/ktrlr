//! Tag rules ported from Hive's tagset, shared by every store that keeps tags: tags compare case-insensitively and the first spelling wins.

/// A tag the rules refuse; the message names the tag and the rule.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct InvalidTag(pub String);

pub const MAX_LENGTH: usize = 40;

/// Trims each tag and drops empty ones and case-insensitive repeats. Does not validate.
pub fn normalize(tags: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for tag in tags {
        let tag = tag.trim();
        if !tag.is_empty() && !contains(&out, tag) {
            out.push(tag.to_string());
        }
    }
    out
}

/// Validates every tag, then normalizes them: the tags as a store keeps them.
pub fn check(tags: &[String]) -> Result<Vec<String>, InvalidTag> {
    for tag in tags {
        validate(tag)?;
    }
    Ok(normalize(tags))
}

/// A comma is refused because editors and command lines use it to separate tags.
pub fn validate(tag: &str) -> Result<(), InvalidTag> {
    let tag = tag.trim();
    if tag.is_empty() {
        return Err(InvalidTag("invalid tag: it is empty".into()));
    }
    let length = tag.chars().count();
    if length > MAX_LENGTH {
        return Err(InvalidTag(format!("invalid tag: {tag:?} is {length} characters; the maximum is {MAX_LENGTH}")));
    }
    if tag.contains(',') || tag.chars().any(char::is_control) {
        return Err(InvalidTag(format!("invalid tag: {tag:?} contains a comma or a control character")));
    }
    Ok(())
}

pub fn contains(tags: &[String], tag: &str) -> bool {
    let tag = tag.trim().to_lowercase();
    tags.iter().any(|t| t.trim().to_lowercase() == tag)
}

pub fn contains_all(tags: &[String], required: &[String]) -> bool {
    required.iter().all(|tag| contains(tags, tag))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tag_rules() {
        assert!(validate("ok").is_ok());
        assert!(validate("  ").is_err());
        assert!(validate("a,b").is_err());
        assert!(validate("a\tb").is_err());
        assert!(validate(&"x".repeat(40)).is_ok());
        assert!(validate(&"x".repeat(41)).is_err());
        assert!(validate(&"é".repeat(40)).is_ok(), "length counts characters");
        let input: Vec<String> = ["A", " a ", "", "b", "B"].map(String::from).to_vec();
        assert_eq!(normalize(&input), vec!["A", "b"]);
    }
}
