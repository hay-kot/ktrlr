//! Path and name globs shared by the daemon's rules and the memory store.

/// Whether `text` matches the glob: `*` matches within one `/` segment, `**` across segments, `?` one character that is not `/`.
/// Letters compare without regard to case when `ignore_case` is set.
pub fn glob_match(pattern: &str, text: &str, ignore_case: bool) -> bool {
    let fold = |s: &str| -> Vec<char> { if ignore_case { s.to_lowercase().chars().collect() } else { s.chars().collect() } };
    matches(&fold(pattern), &fold(text))
}

fn matches(pattern: &[char], text: &[char]) -> bool {
    match pattern.first() {
        None => text.is_empty(),
        Some('*') if pattern.get(1) == Some(&'*') => {
            let rest = &pattern[pattern.iter().take_while(|c| **c == '*').count()..];
            // `**/x` also matches `x` itself: the directories it stands for can be none.
            let none = rest.first() == Some(&'/') && matches(&rest[1..], text);
            none || (0..=text.len()).any(|skip| matches(rest, &text[skip..]))
        }
        Some('*') => {
            let rest = &pattern[1..];
            for skip in 0..=text.len() {
                if matches(rest, &text[skip..]) {
                    return true;
                }
                if text.get(skip) == Some(&'/') || skip == text.len() {
                    break;
                }
            }
            false
        }
        Some('?') => text.first().is_some_and(|c| *c != '/') && matches(&pattern[1..], &text[1..]),
        Some(c) => text.first() == Some(c) && matches(&pattern[1..], &text[1..]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_star_stays_inside_its_segment() {
        assert!(glob_match("grafana/*", "grafana/loki", true));
        assert!(!glob_match("grafana/*", "grafana/loki/x", true));
        assert!(!glob_match("grafana/*", "other/loki", true));
        assert!(glob_match("*/loki", "grafana/loki", true));
        assert!(glob_match("hay-kot/hive*", "hay-kot/hive-desktop", true));
        assert!(glob_match("colonyops/hive", "ColonyOps/Hive", true));
        assert!(!glob_match("colonyops/hive", "ColonyOps/Hive", false));
        assert!(glob_match("a/?", "a/b", true));
        assert!(!glob_match("a/?", "a/bc", true));
    }

    #[test]
    fn a_double_star_crosses_segments() {
        assert!(glob_match("**/.env", ".env", false));
        assert!(glob_match("**/.env", "a/b/.env", false));
        assert!(glob_match("config/**", "config/a/b.yml", false));
        assert!(!glob_match("config/*", "config/a/b.yml", false));
        assert!(glob_match("*.env", "x.env", false));
        assert!(!glob_match("*.env", "dir/x.env", false));
    }
}
