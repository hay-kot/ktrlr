//! How much an agent may do without asking, as the flags each agent CLI takes.
//! The flags are each built-in driver's `permissions`. The workspace presets and
//! the daemon's agent profiles both read them here, so a level means the same
//! flags in a chat and in a session.

use crate::driver;

/// The levels, least to most: the agent asks before it edits or runs anything,
/// edits files on its own, or runs anything without asking.
pub const LEVELS: [&str; 3] = ["ask", "auto", "full"];

/// The flags that give `agent` the permission `level`. None: that agent has no such level here.
pub fn flags(agent: &str, level: &str) -> Option<&'static [String]> {
    driver::built_in(agent)?.permission(level)
}

/// Whether `agent` has permission levels at all.
pub fn has_levels(agent: &str) -> bool {
    driver::built_in(agent).is_some_and(|driver| !driver.permissions.is_empty())
}

/// The level whose flags `given` holds, the highest that matches. A profile with
/// other flags beside them still reads as that level.
pub fn level_of(agent: &str, given: &[String]) -> Option<&'static str> {
    LEVELS
        .iter()
        .rev()
        .copied()
        .find(|level| flags(agent, level).is_some_and(|want| !want.is_empty() && want.iter().all(|w| given.iter().any(|g| g == w))))
        .or_else(|| has_levels(agent).then_some("ask"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::template::presets;

    #[test]
    fn the_built_in_drivers_keep_each_levels_flags() {
        let table: [(&str, &str, &[&str]); 6] = [
            ("claude", "ask", &[]),
            ("claude", "auto", &["--permission-mode", "acceptEdits"]),
            ("claude", "full", &["--dangerously-skip-permissions"]),
            ("codex", "ask", &[]),
            ("codex", "auto", &["--ask-for-approval", "on-request", "--sandbox", "workspace-write"]),
            ("codex", "full", &["--dangerously-bypass-approvals-and-sandbox"]),
        ];
        for (agent, level, want) in table {
            assert_eq!(flags(agent, level).unwrap(), want, "{agent} {level}");
        }
        let levels: usize = driver::built_ins().iter().map(|driver| driver.permissions.len()).sum();
        assert_eq!(levels, table.len(), "a new level needs its row here");
    }

    #[test]
    fn every_preset_starts_with_its_levels_flags() {
        for driver in driver::built_ins() {
            for (level, flags) in &driver.permissions {
                let id = format!("{}-{level}", driver.name);
                let preset = presets().iter().find(|p| p.id == id).unwrap_or_else(|| panic!("no preset {id}"));
                let head = std::iter::once(&driver.command).chain(flags).map(String::as_str).collect::<Vec<_>>().join(" ");
                let rest = preset.command.strip_prefix(&head).unwrap_or_else(|| panic!("{id}: {:?} does not start with {head:?}", preset.command));
                assert!(rest.is_empty() || rest.starts_with(' '), "{id}");
                assert!(!rest.trim_start().starts_with("--permission") && !rest.trim_start().starts_with("--dangerously") && !rest.trim_start().starts_with("--ask"), "{id} has more permission flags");
            }
        }
    }

    #[test]
    fn level_of_reads_profile_flags_back() {
        let given = |f: &[&str]| f.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(level_of("claude", &given(&["--dangerously-skip-permissions", "--verbose"])), Some("full"));
        assert_eq!(level_of("claude", &given(&["--permission-mode", "acceptEdits"])), Some("auto"));
        assert_eq!(level_of("claude", &[]), Some("ask"));
        assert_eq!(level_of("codex", &given(&["--ask-for-approval", "on-request", "--sandbox", "workspace-write"])), Some("auto"));
        assert_eq!(level_of("pi", &[]), None);
        assert!(flags("pi", "full").is_none());
    }
}
