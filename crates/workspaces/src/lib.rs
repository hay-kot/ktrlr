//! Loads agent workspaces and generates their agent files.
//!
//! A workspace root holds `mcps.yaml`, `skills.yml`, a shared skills
//! directory and one directory per workspace. [`store::Store::open`]
//! regenerates a workspace's `AGENTS.gen.md`, `CLAUDE.md`, MCP configs and
//! skills in place. The output follows Hive Desktop's generator byte for
//! byte, so the two can share a workspace directory.

pub mod catalog;
pub mod command;
pub mod env_refs;
pub mod external;
pub mod generate;
pub mod library;
pub mod manifest;
pub mod permissions;
pub mod schema;
pub mod skills;
pub mod store;
pub mod template;
pub mod write;

mod agents;
mod error;
mod fsx;
mod gocompat;
mod wiring;
mod yamlx;

pub use error::Error;

#[cfg(test)]
mod examples {
    use crate::catalog::catalogue;
    use crate::library::parse_library;
    use crate::manifest::parse_workspace;
    use crate::skills::{SharedSkill, SkillName, parse_skill_library, select_skills, skill_names};

    const WORKSPACE: &str = include_str!("../examples/agent-workspace.yaml");
    const MCPS: &str = include_str!("../examples/mcps.yaml");
    const SKILLS: &str = include_str!("../examples/skills.yml");

    #[test]
    fn example_documents_load_and_resolve_against_each_other() {
        let workspace = parse_workspace(WORKSPACE.as_bytes()).unwrap();
        let library = parse_library(MCPS.as_bytes()).unwrap();

        let ids: Vec<String> = catalogue(&library, None)
            .into_iter()
            .map(|entry| entry.id)
            .collect();
        for id in &workspace.mcps {
            assert!(
                ids.contains(id),
                "the example workspace names mcp {id:?}, which the example mcps.yaml and catalogue do not resolve"
            );
        }
    }

    #[test]
    fn example_workspace_enables_a_package_skills_yml_defines() {
        let workspace = parse_workspace(WORKSPACE.as_bytes()).unwrap();
        let library = parse_skill_library(SKILLS.as_bytes()).unwrap();
        let shared = [SharedSkill {
            slug: "terraform-plan".into(),
            description: String::new(),
            body: Vec::new(),
        }];
        let names: Vec<SkillName> = skill_names(&[], &shared);

        let (selected, missing) = select_skills(&library, &workspace.skills, &names);
        assert!(
            missing.is_empty(),
            "the example workspace enables a package skills.yml does not define"
        );
        assert!(
            !selected.is_empty(),
            "the example's enabled package selects nothing"
        );
    }
}
