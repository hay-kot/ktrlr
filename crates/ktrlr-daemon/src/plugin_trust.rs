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

    let shown = |agent: &String, args: &Vec<String>| std::iter::once(agent).chain(args).map(|word| crate::rules::shell_word(word)).collect::<Vec<_>>().join(" ");
    let commands: Vec<LaunchCommand> =
        adds.workspaces.iter().flat_map(|w| w.args.iter().filter(|(_, args)| !args.is_empty()).map(|(agent, args)| LaunchCommand { workspace: w.name.clone(), command: shown(agent, args) })).collect();
    let mut risks = Vec::new();
    for workspace in adds.workspaces.iter().filter(|workspace| workspace.permission == "full") {
        risks.push(format!("{} lets its agent run anything without asking.", workspace.name));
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

#[cfg(test)]
mod tests {
    use super::*;
    use ktrlr_ops::agent::plugin_installs::{AddedWorkflow, AddedWorkspace};

    fn workspace(name: &str, permission: &str, claude: &[&str]) -> AddedWorkspace {
        let args = if claude.is_empty() { Default::default() } else { [("claude".to_owned(), claude.iter().map(|s| (*s).to_owned()).collect())].into() };
        AddedWorkspace { name: name.into(), permission: permission.into(), args }
    }

    fn factory_maker() -> PluginAdds {
        PluginAdds {
            workspaces: vec![workspace("foreman", "full", &["--settings", "claude settings.json"]), workspace("setup", "auto", &[])],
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
    fn the_details_list_what_a_workspace_adds_to_an_agents_command_line() {
        let adds = summarized(factory_maker());
        assert_eq!(adds.summary.commands, [LaunchCommand { workspace: "foreman".into(), command: "claude --settings 'claude settings.json'".into() }], "setup adds nothing, so it has no entry");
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
                "foreman lets its agent run anything without asking.",
                "foreman daily starts a chat on its own, on a schedule.",
                "Workflow deploys runs commands on its own, on a schedule.",
                "Workflow sweep runs commands.",
                "Workflow nightly starts on its own, on a schedule.",
                "Puts factory-source on PATH for its chats and workflows, which can run it.",
            ],
            "setup does not run everything unasked, and triage only chats: neither is a risk line"
        );
    }
}
