//! `agent.detect` and `agent.set`: the agents this machine can run, and their profiles in its daemon.json.

use ktrlr_ops::agent::agents::{
    AgentDetect, AgentDetectIn, AgentDetectOut, AgentLevel, AgentSet, AgentSetIn, AgentSetOut, AgentViewIn, AgentViewInfo, AgentViewOut, AgentViewSet, AgentWire, AgentWireIn, AgentWireOut,
    AgentWiringInfo, DetectedAgent, DetectedProfile, WiringFlags,
};
use ktrlr_ops::agent::conversation::AgentView;
use ktrlr_ops::agent::rules::{AgentProfile, AgentsConfig};
use ktrlr_ops::core::machines::LOCAL;
use ktrlr_proto::{ErrorKind, RpcError};

use crate::{Inner, Router, config, lock};

fn this_machine(machine: &str) -> Result<(), RpcError> {
    if machine != LOCAL {
        return Err(RpcError::new(ErrorKind::Invalid, format!("this daemon serves machine {LOCAL}, not {machine:?}")).hint("the hub forwards an agent op to its machine"));
    }
    Ok(())
}

fn levels_of(command: &str) -> Vec<AgentLevel> {
    let program = crate::agent_sessions::agent_name(command);
    ::workspaces::permissions::LEVELS
        .iter()
        .filter_map(|level| ::workspaces::permissions::flags(&program, level).map(|flags| AgentLevel { level: (*level).to_owned(), flags: flags.iter().map(|f| f.to_string()).collect() }))
        .collect()
}

/// The profile that runs `command`: the one named like it, else the first that runs it.
fn profile_for(agents: &AgentsConfig, command: &str) -> Option<DetectedProfile> {
    let (name, profile) = agents.profiles.get_key_value(command).filter(|(_, p)| p.command == command).or_else(|| agents.profiles.iter().find(|(_, p)| p.command == command))?;
    let program = crate::conversation::agent_key(agents, name);
    Some(DetectedProfile {
        name: name.clone(),
        command: profile.command.clone(),
        flags: profile.flags.clone(),
        level: ::workspaces::permissions::level_of(&program, &profile.flags).map(str::to_owned),
        default: agents.default.as_deref() == Some(name.as_str()),
        warning: resume_warning(&program, profile),
    })
}

fn resume_warning(program: &str, profile: &AgentProfile) -> Option<String> {
    let line = std::iter::once(profile.command.as_str()).chain(profile.flags.iter().map(String::as_str)).collect::<Vec<_>>().join(" ");
    let found = crate::conversation::resume_flags_in(&line, program);
    if found.is_empty() {
        return None;
    }
    Some(format!("The command has {}. Ktrlr sets the conversation itself and drops {}.", found.join(" "), if found.len() == 1 { "it" } else { "them" }))
}

fn wiring_of(wiring: &std::collections::BTreeMap<String, config::AgentWiring>, command: &str) -> AgentWiringInfo {
    let program = crate::agent_sessions::agent_name(command);
    let can = config::wirable().into_iter().find(|(name, _)| *name == program).map(|(_, can)| can);
    let current = wiring.get(&program).copied().unwrap_or_default();
    AgentWiringInfo { mcp: can.is_some_and(|c| c.mcp), skills: can.is_some_and(|c| c.skills), current: WiringFlags { mcp: current.mcp, skills: current.skills } }
}

fn view_of(agents: &AgentsConfig, command: &str) -> AgentViewInfo {
    let program = crate::agent_sessions::agent_name(command).to_lowercase();
    let unavailable = crate::conversation::no_view(&program);
    AgentViewInfo { current: agents.open_in.get(&program).copied().unwrap_or_default(), unavailable }
}

fn detect(inner: &Inner, input: AgentDetectIn) -> Result<AgentDetectOut, RpcError> {
    this_machine(&input.machine)?;
    let found = crate::machines::which_all(&input.commands).map_err(|e| RpcError::new(ErrorKind::Unavailable, e))?;
    let (agents, wiring) = {
        let config = lock(&inner.config);
        (config.agents.clone(), config.agent_wiring.clone())
    };
    let switch_from = input.switch_from;
    let agents = input
        .commands
        .into_iter()
        .zip(found)
        .map(|(command, found)| (crate::conversation::agent_key(&agents, &command), command, found))
        .map(|(key, command, found)| DetectedAgent {
            levels: levels_of(&key),
            profile: profile_for(&agents, &command),
            wiring: wiring_of(&wiring, &key),
            view: view_of(&agents, &key),
            switch: switch_from.as_deref().and_then(|from| {
                let identity = |name: &str| crate::conversation::resolve_agent(inner, &agents, name).ok().and_then(|(_, identity)| identity);
                crate::conversation::swap::offered_how(identity(from).as_ref(), identity(&command).as_ref())
            }),
            command,
            found,
        })
        .collect();
    Ok(AgentDetectOut { machine: LOCAL.to_owned(), agents })
}

/// The profile `input` asks for, starting from the one `agents` has: the level's flags replace the
/// permission flags of any level, every other flag and the env stay.
pub(crate) fn updated_profile(agents: &AgentsConfig, input: &AgentSetIn) -> Result<AgentProfile, RpcError> {
    let name = input.name.trim();
    let mut profile = agents.profiles.get(name).cloned().unwrap_or_else(|| AgentProfile { command: name.to_owned(), flags: Vec::new(), env: Default::default() });
    if let Some(command) = &input.command {
        profile.command = command.trim().to_owned();
    }
    if let Some(level) = &input.level {
        let mut with = agents.clone();
        with.profiles.insert(name.to_owned(), profile.clone());
        let program = crate::conversation::agent_key(&with, name);
        let Some(wanted) = ::workspaces::permissions::flags(&program, level) else {
            return Err(RpcError::new(ErrorKind::Invalid, format!("{program} has no permission levels")).hint("levels exist for claude and codex; set flags in daemon.json for others"));
        };
        // Every word of every level, values included (`acceptEdits`), so a flag's value leaves with it.
        let permission: Vec<&str> = ::workspaces::permissions::LEVELS.iter().filter_map(|l| ::workspaces::permissions::flags(&program, l)).flatten().map(String::as_str).collect();
        let kept = profile.flags.iter().filter(|flag| !permission.contains(&flag.as_str())).cloned();
        profile.flags = wanted.iter().map(|f| f.to_string()).chain(kept).collect();
    }
    Ok(profile)
}

fn set(inner: &Inner, input: AgentSetIn) -> Result<AgentSetOut, RpcError> {
    this_machine(&input.machine)?;
    let mut agents = lock(&inner.config).agents.clone();
    let profile = updated_profile(&agents, &input)?;
    let name = input.name.trim().to_owned();
    agents.profiles.insert(name.clone(), profile.clone());
    if input.default {
        agents.default = Some(name.clone());
    }
    let mut value = serde_json::to_value(&agents).map_err(|e| RpcError::new(ErrorKind::Internal, e.to_string()))?;
    if value["default"].is_null() {
        value.as_object_mut().expect("agents is an object").remove("default");
    }
    let written =
        config::write_key(&inner.options.paths.config_home, "agents", &value, |c| *lock(&inner.config) = c.clone()).map_err(|e| RpcError::new(ErrorKind::Invalid, format!("{e}; nothing changed")))?;
    let default = written.agents.default;
    Ok(AgentSetOut { machine: LOCAL.to_owned(), name, profile, default })
}

fn wire(inner: &Inner, input: AgentWireIn) -> Result<AgentWireOut, RpcError> {
    this_machine(&input.machine)?;
    let mut all = lock(&inner.config).agent_wiring.clone();
    let agent = input.agent.trim().to_owned();
    let mut wiring = all.get(&agent).copied().unwrap_or_default();
    wiring.mcp = input.mcp.unwrap_or(wiring.mcp);
    wiring.skills = input.skills.unwrap_or(wiring.skills);
    config::check_wiring(&agent, wiring).map_err(|e| RpcError::new(ErrorKind::Invalid, e))?;
    all.insert(agent.clone(), wiring);
    let value = serde_json::to_value(&all).map_err(|e| RpcError::new(ErrorKind::Internal, e.to_string()))?;
    config::write_key(&inner.options.paths.config_home, "agent_wiring", &value, |c| *lock(&inner.config) = c.clone())
        .map_err(|e| RpcError::new(ErrorKind::Invalid, format!("{e}; nothing changed")))?;
    Ok(AgentWireOut { machine: LOCAL.to_owned(), agent, mcp: wiring.mcp, skills: wiring.skills })
}

fn set_view(inner: &Inner, input: AgentViewIn) -> Result<AgentViewOut, RpcError> {
    this_machine(&input.machine)?;
    let agent = input.agent.trim().to_lowercase();
    if input.view == AgentView::Conversation {
        if let Some(why) = crate::conversation::no_view(&agent) {
            return Err(RpcError::new(ErrorKind::Invalid, why));
        }
    }
    let mut agents = lock(&inner.config).agents.clone();
    match input.view {
        AgentView::Terminal => drop(agents.open_in.remove(&agent)),
        AgentView::Conversation => drop(agents.open_in.insert(agent.clone(), AgentView::Conversation)),
    }
    let mut value = serde_json::to_value(&agents).map_err(|e| RpcError::new(ErrorKind::Internal, e.to_string()))?;
    if value["default"].is_null() {
        value.as_object_mut().expect("agents is an object").remove("default");
    }
    // The daemon's copy changes with the file, so an agent started right after this answer opens in the new view.
    config::write_key(&inner.options.paths.config_home, "agents", &value, |c| *lock(&inner.config) = c.clone()).map_err(|e| RpcError::new(ErrorKind::Invalid, format!("{e}; nothing changed")))?;
    Ok(AgentViewOut { machine: LOCAL.to_owned(), agent, view: input.view })
}

pub fn agent_handlers(router: &mut Router) {
    router.bind_free::<AgentViewSet>(|inner, _, input| set_view(inner, input));
    router.bind_free::<AgentDetect>(|inner, _, input| detect(inner, input));
    router.bind_free::<AgentSet>(|inner, _, input| set(inner, input));
    router.bind_free::<AgentWire>(|inner, _, input| wire(inner, input));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(name: &str, level: Option<&str>) -> AgentSetIn {
        AgentSetIn { name: name.into(), command: None, level: level.map(str::to_owned), default: false, machine: LOCAL.into() }
    }

    #[test]
    fn a_level_replaces_permission_flags_and_keeps_the_rest() {
        let mut agents = AgentsConfig::default();
        agents.profiles.insert(
            "claude".into(),
            AgentProfile { command: "claude".into(), flags: vec!["--permission-mode".into(), "acceptEdits".into(), "--verbose".into()], env: [("A".into(), "1".into())].into() },
        );
        let full = updated_profile(&agents, &input("claude", Some("full"))).unwrap();
        assert_eq!(full.flags, ["--dangerously-skip-permissions", "--verbose"]);
        assert_eq!(full.env.get("A").map(String::as_str), Some("1"));
        let ask = updated_profile(&agents, &input("claude", Some("ask"))).unwrap();
        assert_eq!(ask.flags, ["--verbose"]);
    }

    #[test]
    fn detect_reports_levels_and_the_profile_for_a_command() {
        let mut agents = AgentsConfig::default();
        agents.profiles.insert("claude".into(), AgentProfile { command: "claude".into(), flags: vec!["--dangerously-skip-permissions".into()], env: Default::default() });
        agents.default = Some("claude".into());
        let profile = profile_for(&agents, "claude").unwrap();
        assert_eq!((profile.level.as_deref(), profile.default), (Some("full"), true));
        assert!(profile_for(&agents, "pi").is_none());
        assert_eq!(profile.warning, None);
        assert_eq!(levels_of("claude").iter().map(|l| l.level.as_str()).collect::<Vec<_>>(), ["ask", "auto", "full"]);
        assert!(levels_of("pi").is_empty());
    }

    #[test]
    fn detect_flags_a_profile_whose_command_resumes_a_conversation() {
        let mut agents = AgentsConfig::default();
        agents.profiles.insert("pi".into(), AgentProfile { command: "pi --continue".into(), flags: Vec::new(), env: Default::default() });
        agents.profiles.insert("claude".into(), AgentProfile { command: "claude".into(), flags: vec!["-r".into(), "abc".into(), "--verbose".into()], env: Default::default() });
        agents.profiles.insert("codex".into(), AgentProfile { command: "codex".into(), flags: vec!["-c".into(), "k=v".into()], env: Default::default() });
        let warning = |command: &str| profile_for(&agents, command).unwrap().warning;
        assert_eq!(warning("pi --continue").as_deref(), Some("The command has --continue. Ktrlr sets the conversation itself and drops it."));
        assert_eq!(warning("claude").as_deref(), Some("The command has -r abc. Ktrlr sets the conversation itself and drops them."));
        assert_eq!(warning("codex"), None, "-c is codex's config override");
    }

    #[test]
    fn detect_reports_what_an_agent_can_take_and_what_is_wired() {
        let mut wiring = std::collections::BTreeMap::new();
        wiring.insert("codex".to_owned(), config::AgentWiring { mcp: true, skills: false });
        let codex = wiring_of(&wiring, "codex");
        assert_eq!((codex.mcp, codex.skills, codex.current.mcp), (true, false, true));
        let pi = wiring_of(&wiring, "pi");
        assert_eq!((pi.mcp, pi.skills, pi.current.skills), (false, true, false));
        assert_eq!(wiring_of(&wiring, "cursor"), AgentWiringInfo::default());
    }

    #[test]
    fn a_new_profile_runs_its_name_and_an_agent_without_levels_refuses_one() {
        let agents = AgentsConfig::default();
        let codex = updated_profile(&agents, &input("codex", Some("auto"))).unwrap();
        assert_eq!(codex.command, "codex");
        assert_eq!(codex.flags, ["--ask-for-approval", "on-request", "--sandbox", "workspace-write"]);
        assert!(updated_profile(&agents, &input("pi", None)).is_ok());
        assert!(updated_profile(&agents, &input("pi", Some("full"))).is_err());
    }
}
