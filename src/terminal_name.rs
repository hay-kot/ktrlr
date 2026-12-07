//! What a terminal is called in the Terminals section, the Pinned list and the pane titles: one rule, so the
//! mods and the Rust rows never drift apart.

use std::collections::HashMap;

/// The tab name a new terminal gets when nobody named it. It is no rename.
const DEFAULT_TAB_NAME: &str = "shell";

pub struct Facts<'a> {
    /// The pane's name, or its tab's when the tab holds only this terminal.
    pub renamed: Option<&'a str>,
    /// The program's name, when it is not the shell.
    pub program: Option<&'a str>,
    pub cwd: Option<&'a str>,
}

/// A name a person gave: not empty and not the default tab name.
pub fn is_given(name: &str) -> bool {
    let name = name.trim();
    !name.is_empty() && name != DEFAULT_TAB_NAME
}

/// A rename wins, then the program that is not the shell, then the cwd's last folder (`~` for home).
pub fn display_name(facts: &Facts, home: &str) -> String {
    let given = |s: Option<&str>| {
        s.map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    given(facts.renamed.filter(|n| is_given(n)))
        .or_else(|| given(facts.program))
        .or_else(|| facts.cwd.map(|cwd| folder_name(cwd, home)))
        .unwrap_or_else(|| "terminal".into())
}

fn folder_name(cwd: &str, home: &str) -> String {
    let trimmed = cwd.trim_end_matches('/');
    if trimmed.is_empty() {
        return "/".into();
    }
    if !home.is_empty() && trimmed == home.trim_end_matches('/') {
        return "~".into();
    }
    trimmed.rsplit('/').next().unwrap_or(trimmed).to_owned()
}

/// A quiet second label for rows that would read the same: the cwd's parent path, or the machine when the
/// paths match too. Rows whose names are unique get none.
pub fn details(
    rows: &[(String, Option<String>, Option<String>)],
    home: &str,
) -> Vec<Option<String>> {
    let mut seen: HashMap<&str, usize> = HashMap::new();
    for (name, ..) in rows {
        *seen.entry(name).or_default() += 1;
    }
    rows.iter()
        .map(|(name, cwd, machine)| {
            if seen[name.as_str()] < 2 {
                return None;
            }
            let parent = cwd
                .as_deref()
                .map(|c| parent_path(c, home))
                .filter(|p| !p.is_empty());
            let twin_has_parent = rows.iter().any(|(n, c, m)| {
                n == name
                    && (c, m) != (cwd, machine)
                    && c.as_deref().map(|c| parent_path(c, home)) != parent
            });
            match (parent, machine) {
                (Some(p), _) if twin_has_parent => Some(p),
                (_, Some(m)) => Some(m.clone()),
                _ => None,
            }
        })
        .collect()
}

fn parent_path(cwd: &str, home: &str) -> String {
    let trimmed = cwd.trim_end_matches('/');
    let parent = trimmed.rsplit_once('/').map_or("", |(parent, _)| parent);
    let home = home.trim_end_matches('/');
    match parent.strip_prefix(home).filter(|_| !home.is_empty()) {
        Some("") => "~".into(),
        Some(rest) => format!("~{rest}"),
        None => parent.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOME: &str = "/Users/h";

    fn name(renamed: Option<&str>, program: Option<&str>, cwd: Option<&str>) -> String {
        display_name(
            &Facts {
                renamed,
                program,
                cwd,
            },
            HOME,
        )
    }

    #[test]
    fn a_rename_beats_the_program_and_the_folder() {
        assert_eq!(
            name(Some("logs"), Some("lazygit"), Some("/work/api")),
            "logs"
        );
    }

    #[test]
    fn the_default_tab_name_is_no_rename() {
        assert_eq!(name(Some("shell"), None, Some("/work/api")), "api");
        assert_eq!(name(Some(" "), Some("npm run dev"), None), "npm run dev");
    }

    #[test]
    fn only_a_name_other_than_the_default_is_given() {
        assert!(is_given("logs"));
        assert!(!is_given("shell"));
        assert!(!is_given(" shell "));
        assert!(!is_given(""));
    }

    #[test]
    fn a_program_beats_the_folder() {
        assert_eq!(name(None, Some("lazygit"), Some("/work/api")), "lazygit");
    }

    #[test]
    fn the_folder_is_its_last_part_and_home_is_a_tilde() {
        assert_eq!(name(None, None, Some("/work/api/")), "api");
        assert_eq!(name(None, None, Some("/Users/h")), "~");
        assert_eq!(name(None, None, Some("/")), "/");
        assert_eq!(name(None, None, None), "terminal");
    }

    #[test]
    fn rows_that_read_the_same_get_the_parent_path_or_the_machine() {
        let rows = [
            ("api".to_owned(), Some("/Users/h/work/api".to_owned()), None),
            ("api".to_owned(), Some("/srv/api".to_owned()), None),
            ("~".to_owned(), Some("/Users/h".to_owned()), None),
        ];
        assert_eq!(
            details(&rows, HOME),
            [Some("~/work".into()), Some("/srv".into()), None]
        );
        let twins = [
            ("~".to_owned(), Some("/Users/h".to_owned()), None),
            ("~".to_owned(), Some("/Users/h".to_owned()), None),
        ];
        assert_eq!(
            details(&twins, HOME),
            [None, None],
            "identical twins have nothing to tell them apart"
        );
        let same_path = [
            ("api".to_owned(), Some("/srv/api".to_owned()), None),
            (
                "api".to_owned(),
                Some("/srv/api".to_owned()),
                Some("box".to_owned()),
            ),
        ];
        assert_eq!(
            details(&same_path, HOME),
            [None, Some("box".into())],
            "this computer needs no label"
        );
    }
}
