//! What a plugin adds, in words for the trust prompt: counted lines per kind, one line per thing that matters for trust, and each
//! workspace's launch command with placeholders in place of its template. The daemon writes it so every screen that asks for trust (the
//! Needs you card, an install from a URL, the CLI's answer) says the same thing.

use ktrlr_ops::agent::plugin_installs::{LaunchCommand, PluginAdds, TrustSummary};

/// `adds` with its summary written from its lists.
pub(crate) fn summarized(mut adds: PluginAdds) -> PluginAdds {
    adds.summary = summary(&adds);
    adds
}

fn summary(adds: &PluginAdds) -> TrustSummary {
    let mut lines = Vec::new();
    let mut line = |one: &str, many: &str, names: Vec<String>| {
        if !names.is_empty() {
            let kind = if names.len() == 1 { one } else { many };
            lines.push(format!("{} {kind}: {}.", names.len(), names.join(", ")));
        }
    };
    line("workspace", "workspaces", adds.workspaces.iter().map(|w| w.name.clone()).collect());
    line("workflow", "workflows", adds.workflows.iter().map(|w| w.name.clone()).collect());
    line("schedule", "schedules", adds.schedules.iter().map(|s| schedule_name(s)).collect());
    line("MCP server", "MCP servers", adds.mcps.clone());
    line("mod", "mods", adds.mods.clone());
    line("skill", "skills", adds.skills.clone());
    line("command", "commands", adds.bin.iter().map(|b| command_name(b)).collect());
    line("required plugin", "required plugins", adds.requires.clone());

    let commands: Vec<LaunchCommand> = adds.workspaces.iter().map(|w| LaunchCommand { workspace: w.name.clone(), command: with_placeholders(&w.command) }).collect();
    let mut risks = Vec::new();
    for workspace in &adds.workspaces {
        if let Some(flags) = unattended_flags(&workspace.command) {
            risks.push(format!("{} runs {} with {flags}.", workspace.name, ::workspaces::command::program(&workspace.command)));
        }
    }
    for schedule in &adds.schedules {
        risks.push(format!("{} starts a chat on its own, on a schedule.", schedule_name(schedule)));
    }
    for workflow in &adds.workflows {
        let commands = workflow.nodes.iter().any(|n| n == "exec");
        let timed = workflow.nodes.iter().any(|n| n == "cron");
        match (commands, timed) {
            (true, true) => risks.push(format!("Workflow {} runs commands on its own, on a schedule.", workflow.name)),
            (true, false) => risks.push(format!("Workflow {} runs commands.", workflow.name)),
            (false, true) => risks.push(format!("Workflow {} starts on its own, on a schedule.", workflow.name)),
            (false, false) => {}
        }
    }
    if !adds.bin.is_empty() {
        let names: Vec<String> = adds.bin.iter().map(|b| command_name(b)).collect();
        let them = if names.len() == 1 { "it" } else { "them" };
        risks.push(format!("Puts {} on PATH for its chats and workflows, which can run {them}.", names.join(", ")));
    }
    TrustSummary { lines, risks, commands }
}

/// `ws#daily` reads as `ws daily`: the `#` is how the record keys it, not a word people use.
fn schedule_name(key: &str) -> String {
    key.replacen('#', " ", 1)
}

/// `bin/factory-source` reads as `factory-source`, the name a chat types.
fn command_name(path: &str) -> String {
    path.rsplit(['/', '\\']).next().unwrap_or(path).to_owned()
}

const PLACEHOLDERS: [&str; 4] = ["<folder>", "<mcp-config>", "<session-id>", "<prompt>"];

/// The command as it launches a new chat, with a placeholder for each value a launch fills in. A command that is not a template it
/// can read shows as nothing more than its program, so no template syntax reaches the person.
fn with_placeholders(command: &str) -> String {
    let Ok(template) = ::workspaces::template::parse(command) else { return ::workspaces::command::program(command) };
    let [dir, mcp_config, session_id, prompt] = PLACEHOLDERS;
    let vars = ::workspaces::template::Vars { dir, mcp_config, session_id, resume: false, prompt };
    let mut line = template.render(&vars);
    // shq quotes each placeholder, because `<` is shell syntax; a placeholder reads better bare.
    for text in PLACEHOLDERS {
        line = line.replace(&::workspaces::template::shq(text), text);
    }
    line
}

/// The flags that let the agent run anything without asking, when the command gives its agent that level.
fn unattended_flags(command: &str) -> Option<String> {
    let agent = ::workspaces::command::program(command);
    let words: Vec<String> = command.split_whitespace().map(str::to_owned).collect();
    if ::workspaces::permissions::level_of(&agent, &words) != Some("full") {
        return None;
    }
    ::workspaces::permissions::flags(&agent, "full").map(|flags| flags.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ktrlr_ops::agent::plugin_installs::{AddedWorkflow, AddedWorkspace};

    const FOREMAN: &str = "claude --dangerously-skip-permissions --settings claude-settings.json --strict-mcp-config --mcp-config {{ .MCPConfig | shq }} {{ if .Resume }}--resume{{ else }}--session-id{{ end }} {{ .SessionID }} {{ if .Prompt }}-- {{ .Prompt | shq }}{{ end }}";
    const SETUP: &str = "claude --permission-mode acceptEdits --strict-mcp-config --mcp-config {{ .MCPConfig | shq }} {{ if .Resume }}--resume{{ else }}--session-id{{ end }} {{ .SessionID }} {{ if .Prompt }}-- {{ .Prompt | shq }}{{ end }}";

    fn factory_maker() -> PluginAdds {
        PluginAdds {
            workspaces: vec![AddedWorkspace { name: "foreman".into(), command: FOREMAN.into() }, AddedWorkspace { name: "setup".into(), command: SETUP.into() }],
            bin: vec!["bin/factory-source".into()],
            ..PluginAdds::default()
        }
    }

    #[test]
    fn the_summary_counts_and_names_each_kind() {
        let adds = summarized(PluginAdds {
            workflows: vec![AddedWorkflow { name: "deploys".into(), nodes: vec!["chat".into()] }],
            schedules: vec!["ops#daily".into(), "ops#weekly".into()],
            mcps: vec!["loki".into()],
            mods: vec!["board".into()],
            skills: vec!["sweep".into(), "tidy".into()],
            requires: vec!["feed".into()],
            ..factory_maker()
        });
        assert_eq!(
            adds.summary.lines,
            [
                "2 workspaces: foreman, setup.",
                "1 workflow: deploys.",
                "2 schedules: ops daily, ops weekly.",
                "1 MCP server: loki.",
                "1 mod: board.",
                "2 skills: sweep, tidy.",
                "1 command: factory-source.",
                "1 required plugin: feed.",
            ]
        );
        assert_eq!(summarized(PluginAdds::default()).summary, TrustSummary::default(), "a plugin that adds nothing says nothing");
    }

    #[test]
    fn launch_commands_show_placeholders_and_never_template_syntax() {
        let adds = summarized(factory_maker());
        assert_eq!(
            adds.summary.commands[0],
            LaunchCommand {
                workspace: "foreman".into(),
                command: "claude --dangerously-skip-permissions --settings claude-settings.json --strict-mcp-config --mcp-config <mcp-config> --session-id <session-id> -- <prompt>".into(),
            }
        );
        let broken = summarized(PluginAdds { workspaces: vec![AddedWorkspace { name: "odd".into(), command: "claude {{ .Nope }}".into() }], ..PluginAdds::default() });
        assert_eq!(broken.summary.commands[0].command, "claude", "a template it can't read shows only its program");
        for launch in adds.summary.commands.iter().chain(&broken.summary.commands) {
            assert!(!launch.command.contains("{{"), "{}", launch.command);
        }
    }

    #[test]
    fn risks_name_unattended_agents_timed_jobs_commands_and_path() {
        let adds = summarized(PluginAdds {
            workflows: vec![
                AddedWorkflow { name: "deploys".into(), nodes: vec!["cron".into(), "exec".into()] },
                AddedWorkflow { name: "sweep".into(), nodes: vec!["exec".into()] },
                AddedWorkflow { name: "nightly".into(), nodes: vec!["chat".into(), "cron".into()] },
                AddedWorkflow { name: "triage".into(), nodes: vec!["chat".into()] },
            ],
            schedules: vec!["foreman#daily".into()],
            ..factory_maker()
        });
        assert_eq!(
            adds.summary.risks,
            [
                "foreman runs claude with --dangerously-skip-permissions.",
                "foreman daily starts a chat on its own, on a schedule.",
                "Workflow deploys runs commands on its own, on a schedule.",
                "Workflow sweep runs commands.",
                "Workflow nightly starts on its own, on a schedule.",
                "Puts factory-source on PATH for its chats and workflows, which can run it.",
            ],
            "setup asks before it runs commands, and triage only chats: neither is a risk line"
        );
        let codex = summarized(PluginAdds { workspaces: vec![AddedWorkspace { name: "fixer".into(), command: "codex --dangerously-bypass-approvals-and-sandbox".into() }], ..PluginAdds::default() });
        assert_eq!(codex.summary.risks, ["fixer runs codex with --dangerously-bypass-approvals-and-sandbox."]);
    }
}
