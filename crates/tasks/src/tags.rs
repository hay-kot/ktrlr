//! The task store's tag edits, on the shared rules in `ktrlr_kernel::tags`.

use ktrlr_kernel::tags::{contains, normalize, validate};

use crate::model::TaskError;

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
