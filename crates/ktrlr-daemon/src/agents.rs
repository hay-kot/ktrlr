//! `agent.detect` and `agent.set`: the agents this machine can run, and their profiles in its daemon.json.

use ::workspaces::driver::{Driver, Integration, Registry};
use ::workspaces::permissions::{LEVELS, level_of};
use ktrlr_ops::agent::agents::{
    AgentDetect, AgentDetectIn, AgentDetectOut, AgentLevel, AgentSet, AgentSetIn, AgentSetOut, AgentViewIn, AgentViewInfo, AgentViewOut, AgentViewSet, AgentWire, AgentWireIn, AgentWireOut,
    AgentWiringInfo, DetectedAgent, DetectedProfile, WiringFlags,
};
use ktrlr_ops::agent::conversation::AgentView;
use ktrlr_ops::agent::rules::{AgentProfile, AgentsConfig};
use ktrlr_ops::core::machines::LOCAL;
use ktrlr_proto::{ErrorKind, RpcError};

use crate::config::{self, AgentWiring, Config};
use crate::conversation::Agent;
use crate::{Inner, Router, lock};

fn this_machine(machine: &str) -> Result<(), RpcError> {
    if machine != LOCAL {
        return Err(RpcError::new(ErrorKind::Invalid, format!("this daemon serves machine {LOCAL}, not {machine:?}")).hint("the hub forwards an agent op to its machine"));
    }
    Ok(())
}

/// What sessions of driver `name` can get of ktrl's own. An ACP agent takes the MCP server in `session/new`, so its driver names no
/// arguments for it.
fn takes(registry: &Registry, name: &str) -> AgentWiring {
    registry
        .get(name)
        .map_or_else(AgentWiring::default, |driver| AgentWiring { mcp: driver.integration == Integration::Acp || !driver.mcp.session_args.is_empty(), skills: !driver.skills.session_args.is_empty() })
}

/// The wiring an agent of driver `name` starts with: `agents.settings.<name>.wire`, else `agent_wiring` for the driver or the nearest
/// one it inherits, less what the agent cannot take. An ACP agent also falls back to the entry of its `adapter`.
pub(crate) fn wiring_in_use(config: &Config, registry: &Registry, name: &str, adapter: &str) -> AgentWiring {
    let own = config.agents.settings.get(name).and_then(|settings| settings.wire).map(|wire| AgentWiring { mcp: wire.mcp, skills: wire.skills });
    let acp = registry.get(name).is_some_and(|driver| driver.integration == Integration::Acp).then_some(adapter);
    let older = || std::iter::once(name).chain(registry.bases(name)).chain(acp).find_map(|name| config.agent_wiring.get(name).copied());
    let (set, can) = (own.or_else(older).unwrap_or_default(), takes(registry, name));
    AgentWiring { mcp: set.mcp && can.mcp, skills: set.skills && can.skills }
}

/// The view a new agent of driver `name` opens in: `agents.settings.<name>.open_in`, else `agents.open_in` for the driver, then for
/// its `adapter`.
pub(crate) fn view_in_use(agents: &AgentsConfig, name: &str, adapter: &str) -> AgentView {
    let own = agents.settings.get(name).and_then(|settings| settings.open_in);
    own.or_else(|| agents.open_in.get(name).or_else(|| agents.open_in.get(adapter)).copied()).unwrap_or_default()
}

/// The name of the driver that starts agent `name`, else of its program.
fn driver_key(agents: &AgentsConfig, registry: &Registry, name: &str) -> String {
    if registry.get(name).is_some() { name.to_owned() } else { crate::conversation::agent_key(agents, name) }
}

fn is_built_in(name: &str) -> bool {
    ::workspaces::driver::built_in(name).is_some()
}

fn levels_of(driver: Option<&Driver>) -> Vec<AgentLevel> {
    LEVELS.iter().filter_map(|level| driver?.permission(level).map(|flags| AgentLevel { level: (*level).to_owned(), flags: flags.to_vec() })).collect()
}

/// The profile that runs `command`: the one named like it, else the first that runs it. A driver's own profile runs it whatever its
/// command.
fn profile_for(agents: &AgentsConfig, registry: &Registry, command: &str) -> Option<DetectedProfile> {
    let (name, profile) =
        agents.profiles.get_key_value(command).filter(|(_, p)| p.command == command || registry.get(command).is_some()).or_else(|| agents.profiles.iter().find(|(_, p)| p.command == command))?;
    let program = driver_key(agents, registry, name);
    // A start reads `settings.permission` only for a name that is a driver's.
    let set = agents.settings.get(name).filter(|_| registry.get(name).is_some()).and_then(|settings| settings.permission.clone());
    Some(DetectedProfile {
        name: name.clone(),
        command: profile.command.clone(),
        flags: profile.flags.clone(),
        level: set.or_else(|| level_of(registry.get(&program)?, &profile.flags).map(str::to_owned)),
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

fn flags(wiring: AgentWiring) -> WiringFlags {
    WiringFlags { mcp: wiring.mcp, skills: wiring.skills }
}

fn detect(inner: &Inner, input: AgentDetectIn) -> Result<AgentDetectOut, RpcError> {
    this_machine(&input.machine)?;
    let found = crate::machines::which_all(&input.commands).map_err(|e| RpcError::new(ErrorKind::Unavailable, e))?;
    let registry = inner.agent_drivers.registry();
    let config = lock(&inner.config).clone();
    let agents = &config.agents;
    let identity = |name: &str| crate::conversation::resolve_agent(inner, agents, name).ok().and_then(|(_, identity)| identity);
    let switch_from = input.switch_from;
    let agents = input
        .commands
        .into_iter()
        .zip(found)
        .map(|(command, found)| {
            let identity_of_command = identity(&command);
            let key = identity_of_command.as_ref().map_or_else(|| driver_key(agents, &registry, &command), |identity| identity.driver.clone());
            let adapter = identity_of_command.as_ref().map_or(key.as_str(), |identity| identity.adapter_name());
            let can = takes(&registry, &key);
            DetectedAgent {
                levels: levels_of(registry.get(&key)),
                profile: profile_for(agents, &registry, &command),
                wiring: AgentWiringInfo { mcp: can.mcp, skills: can.skills, current: flags(wiring_in_use(&config, &registry, &key, adapter)) },
                view: AgentViewInfo { current: view_in_use(agents, &key, adapter), unavailable: no_view(&key, adapter) },
                switch: switch_from.as_deref().and_then(|from| crate::conversation::swap::offered_how(identity(from).as_ref(), identity_of_command.as_ref())),
                command,
                found,
            }
        })
        .collect();
    Ok(AgentDetectOut { machine: LOCAL.to_owned(), agents })
}

fn no_view(name: &str, adapter: &str) -> Option<String> {
    if Agent::named(adapter).is_some() { None } else { crate::conversation::no_view(name) }
}

/// The profile `input` asks for, starting from the one `agents` has: the level's flags replace the
/// permission flags of any level, every other flag and the env stay.
fn updated_profile(agents: &AgentsConfig, registry: &Registry, input: &AgentSetIn) -> Result<AgentProfile, RpcError> {
    let name = input.name.trim();
    let mut profile = agents.profiles.get(name).cloned().unwrap_or_else(|| {
        // A custom driver's name is no program, so its profile runs the program the driver names.
        let command = registry.get(name).map_or_else(|| name.to_owned(), |driver| crate::rules::shell_word(&driver.command));
        AgentProfile { command, flags: Vec::new(), env: Default::default() }
    });
    if let Some(command) = &input.command {
        profile.command = command.trim().to_owned();
    }
    if let Some(level) = &input.level {
        let mut with = agents.clone();
        with.profiles.insert(name.to_owned(), profile.clone());
        let program = driver_key(&with, registry, name);
        let levels = levels_of(registry.get(&program));
        let Some(wanted) = levels.iter().find(|l| l.level == *level) else {
            let has = if levels.is_empty() { "permission levels".to_owned() } else { format!("permission level {level}") };
            return Err(
                RpcError::new(ErrorKind::Invalid, format!("{program} has no {has}")).hint("an agent's levels are the `permissions` of its driver; set flags in daemon.json for one without them")
            );
        };
        // Every word of every level, values included (`acceptEdits`), so a flag's value leaves with it.
        let permission: Vec<&str> = levels.iter().flat_map(|l| &l.flags).map(String::as_str).collect();
        let kept = profile.flags.iter().filter(|flag| !permission.contains(&flag.as_str())).cloned();
        profile.flags = wanted.flags.iter().cloned().chain(kept).collect();
    }
    Ok(profile)
}

fn set(inner: &Inner, input: AgentSetIn) -> Result<AgentSetOut, RpcError> {
    this_machine(&input.machine)?;
    let mut agents = lock(&inner.config).agents.clone();
    let profile = updated_profile(&agents, &inner.agent_drivers.registry(), &input)?;
    let name = input.name.trim().to_owned();
    agents.profiles.insert(name.clone(), profile.clone());
    if input.level.is_some()
        && let Some(settings) = agents.settings.get_mut(&name)
    {
        // The profile's flags carry the level now. A start adds this one's flags to them, so left here it would win.
        settings.permission = None;
    }
    if input.default {
        agents.default = Some(name.clone());
    }
    let written = write_agents(inner, &agents)?;
    let default = written.agents.default;
    Ok(AgentSetOut { machine: LOCAL.to_owned(), name, profile, default })
}

/// Writes the `agents` key. The daemon's copy changes with the file, so an agent started right after the answer uses it.
fn write_agents(inner: &Inner, agents: &AgentsConfig) -> Result<Config, RpcError> {
    let mut value = serde_json::to_value(agents).map_err(|e| RpcError::new(ErrorKind::Internal, e.to_string()))?;
    if value["default"].is_null() {
        value.as_object_mut().expect("agents is an object").remove("default");
    }
    write_key(inner, "agents", &value)
}

fn write_key(inner: &Inner, key: &str, value: &serde_json::Value) -> Result<Config, RpcError> {
    config::write_key(&inner.options.paths.config_home, key, value, |c| *lock(&inner.config) = c.clone()).map_err(|e| RpcError::new(ErrorKind::Invalid, format!("{e}; nothing changed")))
}

/// Writes `agent_wiring`, unless the agent has its own `wire` setting, which a start reads first. A custom driver always gets its own:
/// `agent_wiring` takes only built-in names.
fn wire(inner: &Inner, input: AgentWireIn) -> Result<AgentWireOut, RpcError> {
    this_machine(&input.machine)?;
    let registry = inner.agent_drivers.registry();
    let config = lock(&inner.config).clone();
    let agent = input.agent.trim().to_owned();
    let adapter = crate::conversation::resolve_agent(inner, &config.agents, &agent).ok().and_then(|(_, identity)| identity).map_or_else(|| agent.clone(), |i| i.adapter_name().to_owned());
    let mut wiring = wiring_in_use(&config, &registry, &agent, &adapter);
    wiring.mcp = input.mcp.unwrap_or(wiring.mcp);
    wiring.skills = input.skills.unwrap_or(wiring.skills);
    let own = config.agents.settings.get(&agent).is_some_and(|settings| settings.wire.is_some());
    let invalid = |e| RpcError::new(ErrorKind::Invalid, e);
    if registry.get(&agent).is_some() && (own || !is_built_in(&agent)) {
        config::check_takes(&format!("agents.settings.{agent}.wire"), &agent, wiring, takes(&registry, &agent)).map_err(invalid)?;
        let mut agents = config.agents;
        agents.settings.entry(agent.clone()).or_default().wire = Some(flags(wiring));
        write_agents(inner, &agents)?;
    } else {
        config::check_wiring(&agent, wiring).map_err(invalid)?;
        let mut all = config.agent_wiring;
        all.insert(agent.clone(), wiring);
        write_key(inner, "agent_wiring", &serde_json::to_value(&all).map_err(|e| RpcError::new(ErrorKind::Internal, e.to_string()))?)?;
    }
    Ok(AgentWireOut { machine: LOCAL.to_owned(), agent, mcp: wiring.mcp, skills: wiring.skills })
}

/// Writes `agents.open_in`, unless the agent has its own `open_in` setting, which a start reads first. A custom driver always gets its
/// own: with no entry in `agents.open_in` it would open as its adapter does.
fn set_view(inner: &Inner, input: AgentViewIn) -> Result<AgentViewOut, RpcError> {
    this_machine(&input.machine)?;
    let agent = input.agent.trim().to_lowercase();
    let mut agents = lock(&inner.config).agents.clone();
    let adapter = crate::conversation::resolve_agent(inner, &agents, &agent).ok().and_then(|(_, identity)| identity).map_or_else(|| agent.clone(), |i| i.adapter_name().to_owned());
    if input.view == AgentView::Conversation
        && let Some(why) = no_view(&agent, &adapter)
    {
        return Err(RpcError::new(ErrorKind::Invalid, why));
    }
    let custom = inner.agent_drivers.registry().get(&agent).is_some() && !is_built_in(&agent);
    if custom || agents.settings.get(&agent).is_some_and(|settings| settings.open_in.is_some()) {
        agents.settings.entry(agent.clone()).or_default().open_in = Some(input.view);
    } else {
        match input.view {
            AgentView::Terminal => drop(agents.open_in.remove(&agent)),
            AgentView::Conversation => drop(agents.open_in.insert(agent.clone(), AgentView::Conversation)),
        }
    }
    write_agents(inner, &agents)?;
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

    fn registry() -> Registry {
        Registry::load(&[], &[]).unwrap()
    }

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
        let full = updated_profile(&agents, &registry(), &input("claude", Some("full"))).unwrap();
        assert_eq!(full.flags, ["--dangerously-skip-permissions", "--verbose"]);
        assert_eq!(full.env.get("A").map(String::as_str), Some("1"));
        let ask = updated_profile(&agents, &registry(), &input("claude", Some("ask"))).unwrap();
        assert_eq!(ask.flags, ["--verbose"]);
    }

    #[test]
    fn detect_reports_levels_and_the_profile_for_a_command() {
        let mut agents = AgentsConfig::default();
        agents.profiles.insert("claude".into(), AgentProfile { command: "claude".into(), flags: vec!["--dangerously-skip-permissions".into()], env: Default::default() });
        agents.default = Some("claude".into());
        let profile = profile_for(&agents, &registry(), "claude").unwrap();
        assert_eq!((profile.level.as_deref(), profile.default), (Some("full"), true));
        assert!(profile_for(&agents, &registry(), "pi").is_none());
        assert_eq!(profile.warning, None);
        assert_eq!(levels_of(registry().get("claude")).iter().map(|l| l.level.as_str()).collect::<Vec<_>>(), ["ask", "auto", "full"]);
        assert!(levels_of(registry().get("pi")).is_empty());
    }

    #[test]
    fn detect_flags_a_profile_whose_command_resumes_a_conversation() {
        let mut agents = AgentsConfig::default();
        agents.profiles.insert("pi".into(), AgentProfile { command: "pi --continue".into(), flags: Vec::new(), env: Default::default() });
        agents.profiles.insert("claude".into(), AgentProfile { command: "claude".into(), flags: vec!["-r".into(), "abc".into(), "--verbose".into()], env: Default::default() });
        agents.profiles.insert("codex".into(), AgentProfile { command: "codex".into(), flags: vec!["-c".into(), "k=v".into()], env: Default::default() });
        let warning = |command: &str| profile_for(&agents, &registry(), command).unwrap().warning;
        assert_eq!(warning("pi --continue").as_deref(), Some("The command has --continue. Ktrlr sets the conversation itself and drops it."));
        assert_eq!(warning("claude").as_deref(), Some("The command has -r abc. Ktrlr sets the conversation itself and drops them."));
        assert_eq!(warning("codex"), None, "-c is codex's config override");
    }

    #[test]
    fn a_drivers_own_wiring_wins_over_the_older_key_and_is_cut_to_what_it_takes() {
        let both = AgentWiring { mcp: true, skills: true };
        let machine = [("work.yaml", "version: 1\nname: work\ninherit: claude"), ("gem.yaml", "version: 1\nname: gem\ncommand: gemini\nintegration: acp")];
        let registry = Registry::load(&[], &machine).unwrap();
        let mut config = Config::default();
        config.agent_wiring = [("claude".to_owned(), both), ("codex".to_owned(), AgentWiring { mcp: true, skills: false }), ("gemini".to_owned(), AgentWiring { mcp: true, skills: false })].into();
        let in_use = |config: &Config, name: &str, adapter: &str| wiring_in_use(config, &registry, name, adapter);
        assert_eq!(in_use(&config, "codex", "codex"), AgentWiring { mcp: true, skills: false });
        assert_eq!(in_use(&config, "work", "claude"), both, "inherited");
        assert_eq!(in_use(&config, "gem", "gemini"), AgentWiring { mcp: true, skills: false }, "an ACP agent reads its adapter's entry");
        assert_eq!(in_use(&config, "cursor", "cursor"), AgentWiring::default());
        config.agents.settings.entry("codex".into()).or_default().wire = Some(WiringFlags { mcp: false, skills: true });
        assert_eq!(in_use(&config, "codex", "codex"), AgentWiring::default(), "its own setting wins, and codex takes no skills");
    }

    #[test]
    fn a_new_profile_runs_its_name_and_an_agent_without_levels_refuses_one() {
        let agents = AgentsConfig::default();
        let codex = updated_profile(&agents, &registry(), &input("codex", Some("auto"))).unwrap();
        assert_eq!(codex.command, "codex");
        assert_eq!(codex.flags, ["--ask-for-approval", "on-request", "--sandbox", "workspace-write"]);
        assert!(updated_profile(&agents, &registry(), &input("pi", None)).is_ok());
        assert!(updated_profile(&agents, &registry(), &input("pi", Some("full"))).is_err());
    }
}
