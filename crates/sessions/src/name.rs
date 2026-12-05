//! Session names, after Hive's `session/name.go`.

/// Keeps a long title from producing an unwieldy folder or label.
pub const MAX_LENGTH: usize = 60;

/// Checks a name's length and characters, not its uniqueness.
pub fn validate(name: &str) -> Result<(), String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("session name cannot be empty".into());
    }
    if name.len() > MAX_LENGTH {
        return Err(format!("session name is {} characters; the maximum is {MAX_LENGTH}", name.len()));
    }
    let allowed = |c: char| c.is_ascii_alphanumeric() || matches!(c, ' ' | '_' | '.' | ':' | '/' | '-');
    if !name.starts_with(|c: char| c.is_ascii_alphanumeric()) || !name.chars().all(allowed) {
        return Err("invalid session name: allowed characters are a-z, 0-9, spaces, and - _ : . /".into());
    }
    Ok(())
}

/// Lowercases the name and joins its letters and digits with single hyphens: "Fix/Menu bar" is "fix-menu-bar".
pub fn slugify(name: &str) -> String {
    let mut slug = String::with_capacity(name.len());
    for c in name.trim().chars().flat_map(char::to_lowercase) {
        if c.is_ascii_alphanumeric() {
            slug.push(c);
        } else if !slug.ends_with('-') {
            slug.push('-');
        }
    }
    slug.trim_matches('-').to_owned()
}

/// Appends "-suffix", shortening the name to stay within [`MAX_LENGTH`].
pub fn with_suffix(name: &str, suffix: &str) -> String {
    format!("{}-{suffix}", truncate(name, MAX_LENGTH.saturating_sub(suffix.len() + 1)))
}

fn truncate(name: &str, max: usize) -> &str {
    if name.len() <= max {
        return name;
    }
    let cut = &name[..max];
    let cut = match cut.rfind(['-', '_', ' ', '.', ':', '/']) {
        Some(i) if i > 0 => &cut[..i],
        _ => cut,
    };
    cut.trim_end_matches(['-', '_', ' ', '.', ':', '/'])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_follow_hives_rules() {
        assert!(validate("fix the menu: v2/a_b.c").is_ok());
        assert!(validate("  ").is_err());
        assert!(validate("-leading").is_err());
        assert!(validate("café").is_err());
        assert!(validate(&"a".repeat(61)).is_err());
    }

    #[test]
    fn slugs_join_words_with_one_hyphen() {
        assert_eq!(slugify("Fix/Menu  bar"), "fix-menu-bar");
        assert_eq!(slugify("--x--"), "x");
        assert_eq!(slugify("ktrlr: step 5"), "ktrlr-step-5");
    }

    #[test]
    fn a_suffix_keeps_the_limit_and_cuts_at_a_word() {
        let long = "word ".repeat(20);
        let named = with_suffix(long.trim(), "ab12");
        assert!(named.len() <= MAX_LENGTH, "{named}");
        assert!(named.ends_with("word-ab12"), "{named}");
        assert_eq!(with_suffix("short", "x"), "short-x");
    }
}
