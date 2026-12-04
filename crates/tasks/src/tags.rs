//! Tag rules ported from Hive's tagset: tags compare case-insensitively and the first spelling wins.

use crate::model::TaskError;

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

/// A comma is refused because editors and command lines use it to separate tags.
pub fn validate(tag: &str) -> Result<(), TaskError> {
    let tag = tag.trim();
    if tag.is_empty() {
        return Err(TaskError::Invalid("invalid tag: it is empty".into()));
    }
    let length = tag.chars().count();
    if length > MAX_LENGTH {
        return Err(TaskError::Invalid(format!("invalid tag: {tag:?} is {length} characters; the maximum is {MAX_LENGTH}")));
    }
    if tag.contains(',') || tag.chars().any(char::is_control) {
        return Err(TaskError::Invalid(format!("invalid tag: {tag:?} contains a comma or a control character")));
    }
    Ok(())
}

pub(crate) fn contains(tags: &[String], tag: &str) -> bool {
    let tag = tag.trim().to_lowercase();
    tags.iter().any(|t| t.trim().to_lowercase() == tag)
}

pub(crate) fn contains_all(tags: &[String], required: &[String]) -> bool {
    required.iter().all(|tag| contains(tags, tag))
}

/// Validates every non-empty tag, then normalizes.
pub(crate) fn checked(tags: &[String]) -> Result<Vec<String>, TaskError> {
    for tag in tags.iter().filter(|t| !t.trim().is_empty()) {
        validate(tag)?;
    }
    Ok(normalize(tags))
}

/// Adds, then removes. Only added tags are validated, so a tag stored before the rules existed can still be removed.
pub(crate) fn edit(tags: &[String], add: &[String], remove: &[String]) -> Result<Vec<String>, TaskError> {
    let added = checked(add)?;
    let mut out = tags.to_vec();
    for tag in added {
        if !contains(&out, &tag) {
            out.push(tag);
        }
    }
    out.retain(|tag| !contains(remove, tag));
    Ok(out)
}
