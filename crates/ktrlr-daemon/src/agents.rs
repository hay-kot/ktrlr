//! `agent.detect` and `agent.set`: the agents this machine can run, and their profiles in its daemon.json.

use ktrlr_ops::agent::agents::{AgentDetect, AgentDetectIn, AgentDetectOut, AgentSet, AgentSetIn, AgentSetOut, AgentWire, AgentWireIn, AgentWireOut, DetectedAgent};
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

fn detect(input: AgentDetectIn) -> Result<AgentDetectOut, RpcError> {
    this_machine(&input.machine)?;
    let found = crate::machines::which_all(&input.commands).map_err(|e| RpcError::new(ErrorKind::Unavailable, e))?;
    let agents = input.commands.into_iter().zip(found).map(|(command, found)| DetectedAgent { command, found }).collect();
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
        let program = crate::agent_sessions::agent_name(&profile.command);
        let Some(wanted) = ::workspaces::permissions::flags(&program, level) else {
            return Err(RpcError::new(ErrorKind::Invalid, format!("{program} has no permission levels")).hint("levels exist for claude and codex; set flags in daemon.json for others"));
        };
        // Every word of every level, values included (`acceptEdits`), so a flag's value leaves with it.
        let permission: Vec<&str> = ::workspaces::permissions::LEVELS.iter().filter_map(|l| ::workspaces::permissions::flags(&program, l)).flatten().copied().collect();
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
    let written = config::write_key(&inner.options.paths.config_home, "agents", &value).map_err(|e| RpcError::new(ErrorKind::Invalid, format!("{e}; nothing changed")))?;
    let default = written.agents.default.clone();
    *lock(&inner.config) = written;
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
    let written = config::write_key(&inner.options.paths.config_home, "agent_wiring", &value).map_err(|e| RpcError::new(ErrorKind::Invalid, format!("{e}; nothing changed")))?;
    *lock(&inner.config) = written;
    Ok(AgentWireOut { machine: LOCAL.to_owned(), agent, mcp: wiring.mcp, skills: wiring.skills })
}

pub fn agent_handlers(router: &mut Router) {
    router.bind_free::<AgentDetect>(|_, _, input| detect(input));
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
        agents.profiles.insert("claude".into(), AgentProfile { command: "claude".into(), flags: vec!["--permission-mode".into(), "acceptEdits".into(), "--verbose".into()], env: [("A".into(), "1".into())].into() });
        let full = updated_profile(&agents, &input("claude", Some("full"))).unwrap();
        assert_eq!(full.flags, ["--dangerously-skip-permissions", "--verbose"]);
        assert_eq!(full.env.get("A").map(String::as_str), Some("1"));
        let ask = updated_profile(&agents, &input("claude", Some("ask"))).unwrap();
        assert_eq!(ask.flags, ["--verbose"]);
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
