//! The skills ktrlr ships to every agent workspace, one per toolset. They are
//! rendered from the op catalog, so the text cannot drift from the ops.

use std::collections::BTreeMap;
use std::fmt::Write;

use ::workspaces::skills::RenderedSkill;
use ktrlr_ops::{Catalog, OpInfo, cli};

/// What a toolset is for, as one clause after "Use the ktrl CLI to".
fn purpose(toolset: &str) -> String {
    match toolset {
        "tasks" => "track work: tasks and epics, comments, and picking the next task".to_owned(),
        "sessions" => "start, read, send to and end coding sessions, and list the repositories they start in".to_owned(),
        "runs" => "run background work and follow its steps and logs".to_owned(),
        "terminals" => "read, type into and send keys to terminals".to_owned(),
        "machines" => "list and manage the machines this daemon links to".to_owned(),
        "workspaces" => "list agent workspaces and read what they enable".to_owned(),
        other => format!("use the {other} commands"),
    }
}

fn render(toolset: &str, ops: &[&OpInfo]) -> RenderedSkill {
    let slug = format!("ktrl-{toolset}");
    let description = format!("Use the ktrl CLI to {}.", purpose(toolset));
    let mut body = format!("---\nname: {slug}\ndescription: {}\n---\n\n# ktrl {toolset}\n\n", serde_json::to_string(&description).expect("a string is JSON"));
    body.push_str("Every command takes `--machine <name>` or a machine-qualified id and defaults to this machine.\n");
    for op in ops {
        let path = cli::cli_path(op.spec.name).join(" ");
        let _ = write!(body, "\n## `ktrl {path}`\n\n{} ({}).\n", op.spec.summary, op.spec.effect.as_str());
        if !op.spec.guidance.is_empty() {
            let _ = write!(body, "\n{}\n", op.spec.guidance);
        }
    }
    RenderedSkill::new(slug, body)
}

/// One skill per toolset of `catalog`, sorted by slug.
pub(crate) fn shipped_skills(catalog: &Catalog) -> Vec<RenderedSkill> {
    let mut by_toolset: BTreeMap<&str, Vec<&OpInfo>> = BTreeMap::new();
    for op in catalog.iter() {
        by_toolset.entry(op.spec.toolset).or_default().push(op);
    }
    by_toolset
        .into_iter()
        .map(|(toolset, mut ops)| {
            ops.sort_by_key(|op| op.spec.name);
            render(toolset, &ops)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(skill: &RenderedSkill) -> String {
        String::from_utf8(skill.body.clone()).unwrap()
    }

    #[test]
    fn every_catalog_op_appears_in_exactly_one_skill() {
        let catalog = Catalog::all();
        let skills = shipped_skills(&catalog);
        for op in catalog.iter() {
            let heading = format!("## `ktrl {}`", cli::cli_path(op.spec.name).join(" "));
            let holders: Vec<&str> = skills.iter().filter(|s| text(s).contains(&heading)).map(|s| s.slug.as_str()).collect();
            assert_eq!(holders.len(), 1, "{} is in {holders:?}", op.spec.name);
        }
    }

    #[test]
    fn a_skill_is_named_for_its_toolset_and_opens_with_frontmatter() {
        let skills = shipped_skills(&Catalog::all());
        let slugs: Vec<&str> = skills.iter().map(|s| s.slug.as_str()).collect();
        for expected in ["ktrl-tasks", "ktrl-sessions", "ktrl-runs", "ktrl-workspaces"] {
            assert!(slugs.contains(&expected), "{slugs:?}");
        }
        let tasks = text(skills.iter().find(|s| s.slug == "ktrl-tasks").unwrap());
        assert!(tasks.starts_with("---\nname: ktrl-tasks\ndescription: \"Use the ktrl CLI to "), "{tasks}");
        assert!(tasks.contains("## `ktrl task create`"));
    }
}
