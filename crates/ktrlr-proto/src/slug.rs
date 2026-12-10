//! The slug rule that session names, their folders and the app's name checks share, so the app can tell a taken name
//! before the daemon refuses it.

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

#[cfg(test)]
mod tests {
    use super::slugify;

    #[test]
    fn slugs_join_words_with_one_hyphen() {
        assert_eq!(slugify("Fix/Menu  bar"), "fix-menu-bar");
        assert_eq!(slugify("--x--"), "x");
        assert_eq!(slugify("ktrlr: step 5"), "ktrlr-step-5");
    }
}
