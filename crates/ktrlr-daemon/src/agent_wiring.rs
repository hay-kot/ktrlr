//! Gives a session's agent the `ktrl` MCP server and the shipped `ktrl-*` skills when it starts, as flags on its command
//! line and files under the data home. The person's own agent config is never touched, and the stored command stays
//! theirs: the flags are added at each start, so a change of `agent_wiring` or of the `ktrl` binary reaches the next start.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use ::workspaces::skills::RenderedSkill;
use serde_json::json;

use crate::config::AgentWiring;
use ::workspaces::driver::{self, Launch, Wiring};
use sessions::Identity;

use crate::rules::shell_word;

/// The skills a session agent gets: the ktrl command line per toolset, the fences its replies can draw, and the MCP
/// tools when it has the server.
fn session_skill(slug: &str, mcp: bool) -> bool {
    slug.starts_with("ktrl-") || slug == "ktrlr-render" || (mcp && slug == "ktrlr-mcp")
}

/// `command` with the wiring of the agent it runs (`identity`) added, and the files those arguments name written under
/// `dir`. The driver says which arguments (`mcp.session_args`, `skills.session_args`). An agent with no driver, or
/// wiring that is all off, gets `command` back unchanged.
pub(crate) fn wired(command: &str, identity: Option<&Identity>, wiring: &BTreeMap<String, AgentWiring>, dir: &Path, ktrl: &Path, skills: &[RenderedSkill]) -> io::Result<String> {
    let Some(driver) = identity.and_then(|identity| driver::built_in(&identity.driver)) else { return Ok(command.to_owned()) };
    let Some(w) = wiring.get(&driver.name).copied().filter(|w| w.mcp || w.skills) else { return Ok(command.to_owned()) };
    let skills: Vec<&RenderedSkill> = skills.iter().filter(|s| w.skills && session_skill(&s.slug, w.mcp)).collect();
    let folder = dir.join(&driver.name);
    if driver.takes_plugin() {
        claude_plugin(&folder, w, ktrl, &skills)?;
    }
    let mut skill_dirs = Vec::new();
    if driver.takes_each_skill() {
        let root = folder.join("skills");
        write_skills(&root, &skills)?;
        skill_dirs = skills.iter().map(|s| root.join(&s.slug).to_string_lossy().into_owned()).collect();
    }
    let wiring = Wiring { mcp: w.mcp, skills: w.skills, plugin_dir: &folder.to_string_lossy(), skill_dirs: &skill_dirs, ktrl: &ktrl.to_string_lossy() };
    let launch = Launch { line: Some(command), wiring, ..Launch::default() };
    Ok(launch.build(driver).map_err(io::Error::other)?.line(shell_word))
}

/// One plugin folder carries both: `.mcp.json` for the server and `skills/` for the skills. The layout is claude's
/// (`--plugin-dir`), the one agent that takes a plugin.
fn claude_plugin(plugin: &Path, w: AgentWiring, ktrl: &Path, skills: &[&RenderedSkill]) -> io::Result<()> {
    fs::create_dir_all(plugin.join(".claude-plugin"))?;
    write_if_changed(&plugin.join(".claude-plugin/plugin.json"), &json!({"name": "ktrlr", "description": "ktrl's tools and skills for ktrlr sessions"}).to_string())?;
    let mcp = plugin.join(".mcp.json");
    if w.mcp {
        write_if_changed(&mcp, &json!({"mcpServers": {"ktrl": {"command": ktrl, "args": ["mcp"]}}}).to_string())?;
    } else {
        remove_file(&mcp)?;
    }
    write_skills(&plugin.join("skills"), skills)
}

/// Makes `root` hold exactly `skills`, one `<slug>/SKILL.md` each.
fn write_skills(root: &Path, skills: &[&RenderedSkill]) -> io::Result<()> {
    if skills.is_empty() {
        return match fs::remove_dir_all(root) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
    }
    fs::create_dir_all(root)?;
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        if !skills.iter().any(|s| entry.file_name() == s.slug.as_str()) {
            fs::remove_dir_all(entry.path())?;
        }
    }
    for skill in skills {
        fs::create_dir_all(root.join(&skill.slug))?;
        write_if_changed(&root.join(&skill.slug).join("SKILL.md"), &String::from_utf8_lossy(&skill.body))?;
    }
    Ok(())
}

/// Several sessions start at once: rewriting an unchanged file could cut one that an agent is reading.
fn write_if_changed(path: &Path, text: &str) -> io::Result<()> {
    if fs::read_to_string(path).ok().as_deref() == Some(text) {
        return Ok(());
    }
    crate::paths::write_atomic(path, text)
}

fn remove_file(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Writes the ktrlr session plugin and answers its folder, for a driver whose terminal start loads one
/// (`terminal.hooks_args`, claude). Its SessionStart hook reports the id of the conversation each start, `/clear` and
/// `/resume` lands on (`ktrl hook claude-session-start`, then `conversation.adopt`), so the agent's place keeps
/// following its conversation (resume model, t-c1l39iu1). The conversation view needs none: claude's stream tells it.
/// It is not `agent_wiring`'s to turn off, because nothing else tells ktrlr the new id.
pub(crate) fn session_hooks(dir: &Path, ktrl: &Path) -> io::Result<PathBuf> {
    let plugin = dir.join("claude-session");
    session_plugin(&plugin, ktrl)?;
    Ok(plugin)
}

fn session_plugin(plugin: &Path, ktrl: &Path) -> io::Result<()> {
    fs::create_dir_all(plugin.join(".claude-plugin"))?;
    fs::create_dir_all(plugin.join("hooks"))?;
    write_if_changed(&plugin.join(".claude-plugin/plugin.json"), &json!({"name": "ktrlr-session", "description": "Tells ktrlr which conversation its session's claude runs"}).to_string())?;
    let command = format!("{} hook claude-session-start", shell_word(&ktrl.to_string_lossy()));
    let hooks = json!({"hooks": {"SessionStart": [{"hooks": [{"type": "command", "command": command}]}]}});
    write_if_changed(&plugin.join("hooks/hooks.json"), &hooks.to_string())
}

/// Where the wiring files of this daemon live.
pub(crate) fn dir(data_home: &Path) -> PathBuf {
    data_home.join("wiring")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn skills() -> Vec<RenderedSkill> {
        ["ktrl-tasks", "ktrlr-mcp", "ktrlr-layouts"].map(|slug| RenderedSkill::new(slug, format!("---\nname: {slug}\n---\n"))).to_vec()
    }

    fn wiring(agent: &str, mcp: bool, skills: bool) -> BTreeMap<String, AgentWiring> {
        [(agent.to_owned(), AgentWiring { mcp, skills })].into()
    }

    #[test]
    fn claude_gets_one_plugin_with_the_server_and_the_session_skills() {
        let dir = tempfile::tempdir().unwrap();
        let ktrl = Path::new("/opt/ktrlr/ktrl");
        let line = wired(
            "claude --dangerously-skip-permissions",
            crate::conversation::identity_of("claude --dangerously-skip-permissions").as_ref(),
            &wiring("claude", true, true),
            dir.path(),
            ktrl,
            &skills(),
        )
        .unwrap();
        let plugin = dir.path().join("claude");
        assert_eq!(line, format!("claude --dangerously-skip-permissions --plugin-dir {}", shell_word(&plugin.to_string_lossy())));
        let mcp: serde_json::Value = serde_json::from_str(&fs::read_to_string(plugin.join(".mcp.json")).unwrap()).unwrap();
        assert_eq!(mcp["mcpServers"]["ktrl"], json!({"command": "/opt/ktrlr/ktrl", "args": ["mcp"]}));
        let mut names: Vec<_> = fs::read_dir(plugin.join("skills")).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        assert_eq!(names, ["ktrl-tasks", "ktrlr-mcp"], "the app's own config skills stay out of sessions");

        wired("claude", crate::conversation::identity_of("claude").as_ref(), &wiring("claude", false, true), dir.path(), ktrl, &skills()).unwrap();
        assert!(!plugin.join(".mcp.json").exists() && !plugin.join("skills/ktrlr-mcp").exists(), "turning the server off removes it and its skill");
    }

    #[test]
    fn codex_gets_the_server_with_the_session_env_and_pi_gets_skills() {
        let dir = tempfile::tempdir().unwrap();
        let line = wired("codex --no-daemon", crate::conversation::identity_of("codex --no-daemon").as_ref(), &wiring("codex", true, false), dir.path(), Path::new("/opt/k trl"), &skills()).unwrap();
        assert_eq!(line, r#"codex --no-daemon -c 'mcp_servers.ktrl.command="/opt/k trl"' -c 'mcp_servers.ktrl.args=["mcp"]' -c 'mcp_servers.ktrl.env_vars=["KTRLR_SESSION","KTRLR_TOKEN"]'"#);
        let line = wired("pi", crate::conversation::identity_of("pi").as_ref(), &wiring("pi", false, true), dir.path(), Path::new("/k"), &skills()).unwrap();
        assert_eq!(line, format!("pi --skill {}", shell_word(&dir.path().join("pi").join("skills").join("ktrl-tasks").to_string_lossy())));
    }

    #[test]
    fn a_claude_terminal_gets_the_session_plugin_whose_hook_reports_every_start() {
        let dir = tempfile::tempdir().unwrap();
        let plugin = session_hooks(dir.path(), Path::new("/opt/k trl")).unwrap();
        assert_eq!(plugin, dir.path().join("claude-session"));
        let with_session_hooks = |line: &str| {
            crate::conversation::driver_for(crate::conversation::identity_of(line).as_ref()).map_or(line.to_owned(), |driver| crate::conversation::terminal_start(driver, line, Some(&plugin)))
        };
        let line = with_session_hooks("/opt/claude --resume c-1");
        assert_eq!(line, format!("/opt/claude --plugin-dir {} --resume c-1", shell_word(&plugin.to_string_lossy())));
        let hooks: serde_json::Value = serde_json::from_str(&fs::read_to_string(plugin.join("hooks/hooks.json")).unwrap()).unwrap();
        assert_eq!(hooks["hooks"]["SessionStart"][0], json!({"hooks": [{"type": "command", "command": "'/opt/k trl' hook claude-session-start"}]}));
        assert!(plugin.join(".claude-plugin/plugin.json").is_file());
        assert_eq!(with_session_hooks("codex --no-daemon"), "codex --no-daemon", "only claude has the hook");
        // t-135x278v: the hook went by the program's exact name, while the terminal flags beside it ignore case.
        assert_eq!(with_session_hooks("/Applications/Claude"), format!("/Applications/Claude --plugin-dir {}", shell_word(&plugin.to_string_lossy())));
    }

    #[test]
    fn unwired_programs_and_all_off_keep_the_command() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(wired("claude -c", crate::conversation::identity_of("claude -c").as_ref(), &wiring("codex", true, false), dir.path(), Path::new("/k"), &skills()).unwrap(), "claude -c");
        assert_eq!(wired("claude", crate::conversation::identity_of("claude").as_ref(), &wiring("claude", false, false), dir.path(), Path::new("/k"), &skills()).unwrap(), "claude");
        assert!(fs::read_dir(dir.path()).unwrap().next().is_none(), "nothing written");
    }
}
