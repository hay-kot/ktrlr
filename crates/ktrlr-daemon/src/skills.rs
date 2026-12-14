//! The skills ktrlr ships to agent workspaces. `ktrl-<toolset>` and
//! `ktrlr-mcp` are rendered from the op catalog and the `ktrlr-*` config
//! skills are sections of the app's guide, so none of them can drift from
//! what the build does.

use std::collections::BTreeMap;
use std::fmt::Write;
use std::path::Path;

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
        "memories" => "add, recall, search and curate repository memories: lessons learned, scoped to paths, with links and feedback".to_owned(),
        "glossary" => "look up the terms a Drive project defines: list them, define named ones, and find the ones a text or document uses".to_owned(),
        "reviews" => "put a review of a session's branch diff and read, list and dismiss reviews".to_owned(),
        other => format!("use the {other} commands"),
    }
}

/// When an agent should load the toolset's skill. Most say what the commands do; ask says when to reach for it, because
/// an agent that does not think to ask never looks for a way to.
fn description(toolset: &str) -> String {
    match toolset {
        "ask" => "Use when you need the person to decide before you go on: a design choice, an approval, a missing fact. Put every question you have in one ask.".to_owned(),
        other => format!("Use the ktrl CLI to {}.", purpose(other)),
    }
}

fn render(toolset: &str, ops: &[&OpInfo]) -> RenderedSkill {
    let slug = format!("ktrl-{toolset}");
    let description = description(toolset);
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

/// Every skill this build ships, sorted by slug: one per toolset of
/// `catalog`, `ktrlr-mcp`, and the config skills, which name `config_home`.
pub(crate) fn shipped_skills(catalog: &Catalog, config_home: &Path) -> Vec<RenderedSkill> {
    let mut skills = toolset_skills(catalog);
    skills.push(mcp_skill(catalog));
    skills.extend(config_skills(GUIDE, config_home));
    skills.push(setup_skill(config_home));
    skills.push(render_skill());
    skills.sort_by(|a, b| a.slug.cmp(&b.slug));
    skills
}

fn frontmatter(slug: &str, description: &str) -> String {
    format!("---\nname: {slug}\ndescription: {}\n---\n\n", serde_json::to_string(description).expect("a string is JSON"))
}

/// The tools `ktrl mcp` serves, named as an agent sees them.
fn mcp_skill(catalog: &Catalog) -> RenderedSkill {
    let mut by_toolset: BTreeMap<&str, Vec<&OpInfo>> = BTreeMap::new();
    for op in catalog.iter() {
        by_toolset.entry(op.spec.toolset).or_default().push(op);
    }
    let mut body = frontmatter(
        "ktrlr-mcp",
        "Drive ktrlr's daemon through the ktrl MCP server: tasks, sessions and chats, runs, terminals, machines and agent workspaces on this machine and the machines it links to.",
    );
    body.push_str("# The ktrl MCP server\n\n");
    body.push_str("The `ktrl` MCP server (`ktrl mcp`) lists a default set of the ktrl daemon's ops as tools (`--tools all` lists every op), and `op_search` and `op_call` reach every other op. A tool is named for the op with `_` for `.` (`task.create` is `task_create`; Claude shows it as `mcp__ktrl__task_create`, and as `mcp__plugin_ktrlr_ktrl__task_create` in a session that ktrlr wired). Each tool's description and input schema are the reference; this is the map. The same ops are on the command line as `ktrl <noun> <verb>` (`ktrl task create --help`).\n\n");
    body.push_str("- Ops take `machine` (default this one) or a machine-qualified id (`box/t-1a2b`); lists merge every machine.\n");
    body.push_str("- Read tools change nothing. Ask before a write tool that ends, deletes or changes something the person did not ask about.\n");
    body.push_str("- Errors carry a kind (bad input, not found, conflict, unavailable) and often a hint: read it before you retry.\n");
    for (toolset, mut ops) in by_toolset {
        ops.sort_by_key(|op| op.spec.name);
        let _ = write!(body, "\n## {toolset}\n\n");
        for op in ops {
            let _ = writeln!(body, "- `{}`: {} ({}).", op.spec.name.replace('.', "_"), op.spec.summary, op.spec.effect.as_str());
        }
    }
    RenderedSkill::new("ktrlr-mcp", body)
}

/// `/setup`, the guided first run of the Ktrlr workspace. It is the front door: it checks each step with ops and sends the reader to
/// the config skills for reference, so it names no rule they do not.
fn setup_skill(config_home: &Path) -> RenderedSkill {
    RenderedSkill::new("setup", include_str!("setup_skill.md").replace("{config_home}", &config_home.display().to_string()))
}

/// `ktrlr-render`: the fences ktrlr draws, each with one example that draws (`the_render_skill_examples_all_draw` in `src/markdown/fences.rs` checks them).
fn render_skill() -> RenderedSkill {
    RenderedSkill::new("ktrlr-render", include_str!("render_skill.md"))
}

/// The app's guide, which it writes into the config home as `AGENTS.md`.
const GUIDE: &str = include_str!("../../../defaults/AGENTS.md");

/// Each config skill: its slug, description and the guide's `## ` sections
/// it carries. Every section belongs to one skill; the first also carries the
/// guide's opening, and takes any section not listed here.
const CONFIG_SKILLS: &[(&str, &str, &[&str])] = &[
    (
        "ktrlr-setup",
        "Set up and change the ktrlr app: its config home and files, settings.json (the person: zoom, fonts, theme, sounds), features.json (pages, the conversation view, chats), programs.json, herdr-core, and how to edit safely and check the window.",
        &[
            "Two programs",
            "What you can and can't do",
            "Changing things safely",
            "Seeing the window",
            "The files",
            "The person: `settings.json`",
            "Features: `features.json`",
            "Programs: `programs.json`",
            "herdr-core (`hc`)",
            "Keep in mind",
        ],
    ),
    (
        "ktrlr-layouts",
        "Change how the ktrlr window looks and is arranged: spaces, tabs and terminals, layouts/*.json, blocks, pages, themes and colors, fonts, pane frames and floating blocks.",
        &["The model: spaces, tabs, terminals", "Layouts: `layouts/<name>.json`"],
    ),
    ("ktrlr-keys", "Rebind keys in ktrlr's keys.json and look up the app commands a key, menu, palette row or mod can run.", &["Keys: `keys.json`", "Commands"]),
    (
        "ktrlr-mods",
        "Write and fix ktrlr mods: panels, views, status pills and link handlers in JavaScript on gpui-kit, in the config home or inside a plugin, with the ktrlr module (ktrlr.d.ts), mod.json, and `ktrlr check` before you finish.",
        &["What mods are written in", "Mods: `mods/<name>/`"],
    ),
    (
        "ktrlr-plugins",
        "Draft, test and share ktrlr plugins: collections (ktrlr-plugins.yaml), plugin.yaml inputs, inboxes and Drive folders, plugin workspaces with schedules, workflows, mods, skills and bin commands, jobs and their per-machine switches, installs and trust, the JSON Schemas of every plugin file, and which plugin commands only the person may run.",
        &["Plugins: `ktrlr-plugins.yaml` and `plugin.yaml`"],
    ),
    (
        "ktrlr-daemon",
        "Configure and drive the ktrl daemon: daemon.json (repo roots, per-repo rules, agent profiles, agent workspaces), machines, coding sessions and chats, tasks, memories, reviews, runs, pins, agent workspaces and their schedules, Drive and Ktrlr Cloud, the inbox and its workflows (sources, scripts, cron, chat and session nodes), actions.yml, and the ktrl command line.",
        &["The ktrl daemon (`ktrl`)"],
    ),
    (
        "ktrlr-remote-access",
        "Reach ktrlr's terminals and agents from a phone or another computer: a VPN such as Tailscale, ssh with key auth, keeping the computer awake, and herdr-core session ktrlr (HC_SESSION in ~/.zshenv for clients like the Herdr phone app).",
        &["Reaching ktrlr's terminals from a phone or another computer"],
    ),
];

/// `guide` split at its level-two headings, outside code fences: the opening
/// first under "", then each `## ` heading with its text.
fn guide_sections(guide: &str) -> Vec<(&str, String)> {
    let mut sections: Vec<(&str, String)> = vec![("", String::new())];
    let mut fenced = false;
    for line in guide.lines() {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
        }
        match line.strip_prefix("## ") {
            Some(heading) if !fenced => sections.push((heading.trim(), format!("{line}\n"))),
            _ => {
                let text = &mut sections.last_mut().expect("starts with the opening").1;
                text.push_str(line);
                text.push('\n');
            }
        }
    }
    sections
}

fn config_skills(guide: &str, config_home: &Path) -> Vec<RenderedSkill> {
    let home = config_home.display();
    let mut bodies: Vec<String> = CONFIG_SKILLS
        .iter()
        .map(|(slug, description, _)| {
            let mut body = frontmatter(slug, description);
            let _ = write!(
                body,
                "Ktrlr's config home on this machine is `{home}`. Every file this skill names lives there (\"this folder\" below means it), beside the app's whole guide, `{home}/AGENTS.md`, and the mod type files `ktrlr.d.ts` and `gpui-kit.d.ts`. The daemon's own config is `{home}/daemon.json`. The text below is the part of that guide this skill covers, as of this ktrlr version.\n\n"
            );
            body
        })
        .collect();
    for (heading, text) in guide_sections(guide) {
        let owner = CONFIG_SKILLS.iter().position(|(_, _, headings)| headings.contains(&heading)).unwrap_or(0);
        let text = if heading.is_empty() { text.lines().filter(|l| !l.starts_with("<!--")).map(|l| format!("{l}\n")).collect() } else { text };
        bodies[owner].push_str(&text);
    }
    CONFIG_SKILLS.iter().zip(bodies).map(|((slug, _, _), body)| RenderedSkill::new(*slug, body)).collect()
}

/// One skill per toolset of `catalog`, sorted by slug.
fn toolset_skills(catalog: &Catalog) -> Vec<RenderedSkill> {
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
        let skills = toolset_skills(&catalog);
        for op in catalog.iter() {
            let heading = format!("## `ktrl {}`", cli::cli_path(op.spec.name).join(" "));
            let holders: Vec<&str> = skills.iter().filter(|s| text(s).contains(&heading)).map(|s| s.slug.as_str()).collect();
            assert_eq!(holders.len(), 1, "{} is in {holders:?}", op.spec.name);
        }
    }

    #[test]
    fn a_skill_is_named_for_its_toolset_and_opens_with_frontmatter() {
        let skills = shipped_skills(&Catalog::all(), Path::new("/home/a/.config/ktrlr"));
        let slugs: Vec<&str> = skills.iter().map(|s| s.slug.as_str()).collect();
        for expected in ["ktrl-tasks", "ktrl-sessions", "ktrl-runs", "ktrl-workspaces"] {
            assert!(slugs.contains(&expected), "{slugs:?}");
        }
        let tasks = text(skills.iter().find(|s| s.slug == "ktrl-tasks").unwrap());
        assert!(tasks.starts_with("---\nname: ktrl-tasks\ndescription: \"Use the ktrl CLI to "), "{tasks}");
        assert!(tasks.contains("## `ktrl task create`"));
    }

    #[test]
    fn asking_the_person_is_its_own_skill_with_a_trigger() {
        let skills = toolset_skills(&Catalog::all());
        let ask = text(skills.iter().find(|s| s.slug == "ktrl-ask").unwrap());
        assert!(ask.starts_with("---\nname: ktrl-ask\ndescription: \"Use when you need the person to decide before you go on: "), "{ask}");
        assert!(ask.contains("## `ktrl ask create`"), "{ask}");
        for batching in ["Put every question you have in one ask.", "Never make one ask per question", "ktrl ask create --input -", "\"questions\": ["] {
            assert!(ask.contains(batching), "the skill teaches one ask for several questions ({batching}): {ask}");
        }
        let sessions = text(skills.iter().find(|s| s.slug == "ktrl-sessions").unwrap());
        assert!(!sessions.contains("## `ktrl ask "), "{sessions}");
    }

    #[test]
    fn every_guide_section_belongs_to_one_config_skill() {
        let sections = guide_sections(GUIDE);
        let headings: Vec<&str> = sections.iter().map(|(h, _)| *h).filter(|h| !h.is_empty()).collect();
        for heading in &headings {
            let owners = CONFIG_SKILLS.iter().filter(|(_, _, hs)| hs.contains(heading)).count();
            assert_eq!(owners, 1, "guide section {heading:?} must be listed in exactly one CONFIG_SKILLS entry");
        }
        for (slug, _, hs) in CONFIG_SKILLS {
            for heading in *hs {
                assert!(headings.contains(heading), "{slug} lists {heading:?}, which the guide no longer has");
            }
        }
    }

    #[test]
    fn config_skills_carry_the_whole_guide_and_name_the_config_home() {
        let skills = config_skills(GUIDE, Path::new("/home/a/.config/ktrlr"));
        let all: String = skills.iter().map(text).collect();
        for line in GUIDE.lines().filter(|l| !l.starts_with("<!--")) {
            assert!(all.contains(line), "lost from the skills: {line}");
        }
        let daemon = text(skills.iter().find(|s| s.slug == "ktrlr-daemon").unwrap());
        assert!(daemon.starts_with("---\nname: ktrlr-daemon\n"), "{daemon}");
        assert!(daemon.contains("`/home/a/.config/ktrlr/daemon.json`"));
        assert!(daemon.contains("## The ktrl daemon (`ktrl`)"));
        assert!(!daemon.contains("## Keys"));
        assert!(text(&skills[0]).contains("# Ktrlr app"));
        let plugins = text(skills.iter().find(|s| s.slug == "ktrlr-plugins").unwrap());
        assert!(plugins.contains("### Writing a plugin") && plugins.contains("- **Plugins** are bundles"), "{plugins}");
        assert!(!daemon.contains("- **Plugins** are bundles"), "plugins have their own skill");
    }

    #[test]
    fn setup_is_a_skill_a_person_types_and_names_the_config_home() {
        let skills = shipped_skills(&Catalog::all(), Path::new("/home/a/.config/ktrlr"));
        let setup = text(skills.iter().find(|s| s.slug == "setup").expect("setup ships"));
        assert!(setup.starts_with("---\nname: setup\ndescription: "), "{setup}");
        assert!(setup.contains("`/home/a/.config/ktrlr`") && !setup.contains("{config_home}"), "{setup}");
        for skill in ["ktrlr-setup", "ktrlr-daemon", "ktrlr-plugins", "ktrlr-remote-access", "ktrlr-layouts", "ktrlr-keys"] {
            assert!(skills.iter().any(|s| s.slug == skill), "/setup sends the reader to {skill}, which must ship");
        }
    }

    #[test]
    fn the_mcp_skill_names_every_tool_as_ktrl_mcp_serves_it() {
        let catalog = Catalog::all();
        let skill = text(&mcp_skill(&catalog));
        for tool in ktrlr_ops::mcp::tools(&catalog, "") {
            let name = tool["name"].as_str().unwrap();
            assert!(skill.contains(&format!("- `{name}`: ")), "{name} missing");
        }
    }
}
