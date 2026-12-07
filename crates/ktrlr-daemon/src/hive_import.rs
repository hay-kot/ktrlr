//! Translates the `agents:` and `rules:` of a Hive `config.yaml` into the
//! `agents` and `rules` of `daemon.json`. It reads nothing but those two
//! sections, never writes config, and reports every key it drops or cannot map.

use std::collections::BTreeMap;

use ktrlr_ops::agent::rules::{AgentProfile, AgentsConfig, Rule, RuleTerminal};
use ktrlr_ops::agent::sessions::CloneStrategy;
use serde::Serialize;
use serde_yaml::Value;

#[derive(Debug, Default, PartialEq, Eq, Serialize)]
pub struct Translation {
    pub agents: AgentsConfig,
    pub rules: Vec<Rule>,
    /// What was dropped or could not be mapped, one line each, so nothing disappears silently.
    pub dropped: Vec<String>,
}

pub fn translate(yaml: &str) -> Result<Translation, String> {
    let root: Value = serde_yaml::from_str(yaml).map_err(|e| format!("not YAML: {e}"))?;
    let mut out = Translation::default();
    if let Some(agents) = root.get("agents") {
        translate_agents(agents, &mut out);
    }
    if let Some(rules) = root.get("rules") {
        let Some(rules) = rules.as_sequence() else { return Err("rules is not a list".into()) };
        let mut prefix_matches = Vec::new();
        for (index, rule) in rules.iter().enumerate() {
            if let Some(translated) = translate_rule(index, rule, &mut out.dropped, &mut prefix_matches) {
                out.rules.push(translated);
            }
        }
        if !prefix_matches.is_empty() {
            out.dropped.push(format!(
                "patterns without a trailing `$` or `.*` matched any repository whose name starts with them in Hive; ktrlr patterns match the whole owner/repo. Add `*` for a prefix: {}",
                prefix_matches.join(", ")
            ));
        }
    }
    Ok(out)
}

const HIVE_DRIVE_INIT: &str = "hive drive init";
const KTRL_DRIVE_INIT: &str = "ktrl drive init";

fn translate_agents(agents: &Value, out: &mut Translation) {
    let Some(map) = agents.as_mapping() else {
        out.dropped.push("agents is not a mapping".into());
        return;
    };
    for (key, value) in map {
        let Some(key) = key.as_str() else { continue };
        match key {
            "default" => out.agents.default = value.as_str().map(str::to_owned),
            "agent_selector" => out.dropped.push("agents.agent_selector: no ktrlr equivalent".into()),
            name => match profile(name, value) {
                Ok(profile) => {
                    out.agents.profiles.insert(name.to_owned(), profile);
                }
                Err(why) => out.dropped.push(format!("agents.{name}: {why}")),
            },
        }
    }
}

fn profile(name: &str, value: &Value) -> Result<AgentProfile, String> {
    let command = value.get("command").and_then(Value::as_str).ok_or("has no command, so it is not a profile")?;
    let flags = match value.get("flags") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Sequence(items)) => items.iter().filter_map(|f| f.as_str().map(str::to_owned)).collect(),
        Some(Value::String(flags)) => flags.split_whitespace().map(str::to_owned).collect(),
        Some(_) => return Err(format!("flags of {name} are not a list")),
    };
    let env: BTreeMap<String, String> = value.get("env").and_then(Value::as_mapping).map(|env| env.iter().filter_map(|(k, v)| Some((k.as_str()?.to_owned(), v.as_str()?.to_owned()))).collect()).unwrap_or_default();
    Ok(AgentProfile { command: command.to_owned(), flags, env })
}

fn translate_rule(index: usize, rule: &Value, dropped: &mut Vec<String>, prefix_matches: &mut Vec<String>) -> Option<Rule> {
    let Some(map) = rule.as_mapping() else {
        dropped.push(format!("rules[{index}]: not a mapping, skipped"));
        return None;
    };
    let regex = rule.get("pattern").and_then(Value::as_str).unwrap_or_default();
    let (pattern, anchored) = match glob_of(regex) {
        Ok(translated) => translated,
        Err(why) => {
            dropped.push(format!("rules[{index}] skipped: pattern {regex:?} {why}"));
            return None;
        }
    };
    if !anchored {
        prefix_matches.push(format!("{regex:?}"));
    }
    let mut out = Rule { pattern, ..Rule::default() };
    let mut note = |text: String| dropped.push(format!("rules[{index}] ({regex:?}): {text}"));
    for (key, value) in map {
        let Some(key) = key.as_str() else { continue };
        match key {
            "pattern" => {}
            "agent" => out.agent = value.as_str().map(str::to_owned),
            "commands" => {
                out.setup = strings(value);
                for command in out.setup.iter_mut().filter(|c| c.contains(HIVE_DRIVE_INIT)) {
                    let imported = command.replace(HIVE_DRIVE_INIT, KTRL_DRIVE_INIT);
                    note(format!("setup command {command:?} imported as {imported:?}: ktrl makes the same .hive link without the hive binary"));
                    *command = imported;
                }
                for command in out.setup.iter().filter(|c| c.contains(".config/hive")) {
                    note(format!("setup command {command:?} uses a path under ~/.config/hive: kept, but check the script stays there"));
                }
            }
            "copy" => out.copy = strings(value),
            "branch_template" => match value.as_str().map(branch_template) {
                Some(Ok(template)) => out.branch_template = Some(template),
                Some(Err(why)) => note(format!("branch_template {why}")),
                None => note("branch_template is not a string".into()),
            },
            "clone_strategy" => match value.as_str() {
                Some("worktree") => out.clone_strategy = Some(CloneStrategy::Worktree),
                Some("full") => out.clone_strategy = Some(CloneStrategy::Full),
                other => note(format!("clone_strategy {other:?} has no ktrlr strategy")),
            },
            "windows" => match windows(value) {
                Ok((terminals, notes)) => {
                    out.terminals = terminals;
                    notes.into_iter().for_each(&mut note);
                }
                Err(why) => note(format!("windows {why}")),
            },
            "max_recycled" => note(format!("max_recycled: {} has no ktrlr equivalent yet, dropped", scalar(value))),
            "recycle" => note("recycle commands have no ktrlr equivalent yet, dropped".into()),
            "clone_protocol" => note(format!("clone_protocol: {} has no ktrlr equivalent yet, dropped", scalar(value))),
            other => note(format!("{other} is not a Hive rule field ktrlr knows, dropped")),
        }
    }
    Some(out)
}

fn strings(value: &Value) -> Vec<String> {
    value.as_sequence().into_iter().flatten().filter_map(|v| v.as_str().map(str::to_owned)).collect()
}

fn scalar(value: &Value) -> String {
    serde_yaml::to_string(value).map(|s| s.trim().to_owned()).unwrap_or_default()
}

/// `{{ .Slug }}` becomes `{slug}` and `{{ .Name }}` becomes `{name}`. Any other template action cannot be mapped.
fn branch_template(template: &str) -> Result<String, String> {
    let mut out = String::new();
    let mut rest = template;
    while let Some(open) = rest.find("{{") {
        out.push_str(&rest[..open]);
        let Some(close) = rest[open..].find("}}") else { return Err(format!("{template:?} has an unclosed template action")) };
        let action = rest[open + 2..open + close].trim();
        out.push_str(match action {
            ".Slug" => "{slug}",
            ".Name" => "{name}",
            _ => return Err(format!("{template:?} uses {{{{ {action} }}}}, which has no ktrlr placeholder")),
        });
        rest = &rest[open + close + 2..];
    }
    out.push_str(rest);
    Ok(out)
}

/// The windows of a rule as terminals. The agent window is dropped: the agent terminal is always started.
fn windows(value: &Value) -> Result<(Option<Vec<RuleTerminal>>, Vec<String>), String> {
    let list = value.as_sequence().ok_or("is not a list")?;
    let (mut terminals, mut notes) = (Vec::new(), Vec::new());
    for window in list {
        let name = window.get("name").and_then(Value::as_str).unwrap_or_default();
        let command = window.get("command").and_then(Value::as_str);
        if name.contains("agentWindow") || command.is_some_and(|c| c.contains("agentCommand")) {
            notes.push("windows: the agent window is dropped, ktrlr's agent terminal does the same".into());
        } else if name.contains("{{") || command.is_some_and(|c| c.contains("{{")) {
            notes.push(format!("windows: {name:?} uses template actions, dropped"));
        } else if name.is_empty() {
            notes.push("windows: a window with no name, dropped".into());
        } else {
            terminals.push(RuleTerminal { name: name.to_owned(), command: command.map(str::to_owned) });
        }
    }
    Ok(((!terminals.is_empty()).then_some(terminals), notes))
}

/// A Hive pattern is a regex on the raw remote URL. The ones that name an owner and a repository become a glob on `owner/repo`. Answers the glob and whether the regex was anchored at its end.
fn glob_of(regex: &str) -> Result<(String, bool), String> {
    if regex.is_empty() {
        return Ok((String::new(), true));
    }
    let mut rest = regex.strip_prefix('^').unwrap_or(regex);
    for lead in [".*[:/]", ".*[/:]", ".*/", ".*:"] {
        if let Some(stripped) = rest.strip_prefix(lead) {
            rest = stripped;
            break;
        }
    }
    let (rest, end_anchor) = match rest.strip_suffix('$') {
        Some(stripped) => (stripped, true),
        None => (rest, false),
    };
    let rest = rest.strip_suffix("(\\.git)?").or_else(|| rest.strip_suffix("\\.git")).unwrap_or(rest);
    let glob = rest.replace(".*", "*").replace("\\.", ".").replace("\\-", "-");
    if glob.chars().any(|c| "[](){}|+?^$\\".contains(c)) {
        return Err("is a regex this translator cannot turn into a glob on owner/repo".into());
    }
    let mut parts = glob.split('/');
    let shaped = matches!((parts.next(), parts.next(), parts.next()), (Some(owner), Some(repo), None) if !owner.is_empty() && !repo.is_empty());
    if !shaped {
        return Err(format!("becomes {glob:?}, which is not owner/repo"));
    }
    let open_end = glob.ends_with('*');
    Ok((glob, end_anchor || open_end))
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = r#"
tmux:
  poll_interval: 1.5s
agents:
  agent_selector: true
  default: claude
  claude:
    command: claude
    flags: ["--dangerously-skip-permissions"]
  pi:
    command: pi
    flags: []
usercommands:
  Open:
    sh: "zed {{ .Path }}"
rules:
  - pattern: ""
    branch_template: "me/{{ .Slug }}"
    max_recycled: 3
    commands:
      - setup all
    windows:
      - name: "{{ agentWindow }}"
        command: '{{ agentCommand }} {{ agentFlags }} {{ .Prompt | shq }}'
        focus: true
  - pattern: ".*[:/]acme/.*"
    commands:
      - trust
  - pattern: ".*[:/]acme/big"
    max_recycled: 0
    clone_strategy: worktree
  - pattern: '.*[:/]acme/tool(\.git)?$'
    commands:
      - ~/.config/hive/link.sh tool
  - pattern: ".*[:/]acme/web"
    commands:
      - bun install
      - if git remote get-url origin >/dev/null 2>&1; then hive drive init; fi
      - bun run prepare
    windows:
      - name: dev
        command: bun run dev
"#;

    #[test]
    fn the_agents_become_profiles_and_the_selector_is_reported() {
        let got = translate(FIXTURE).unwrap();
        assert_eq!(got.agents.default.as_deref(), Some("claude"));
        assert_eq!(got.agents.profiles["claude"].flags, ["--dangerously-skip-permissions"]);
        assert_eq!(got.agents.profiles["pi"], AgentProfile { command: "pi".into(), flags: vec![], env: BTreeMap::new() });
        assert!(got.dropped.iter().any(|d| d.contains("agent_selector")));
    }

    #[test]
    fn every_regex_becomes_a_glob_on_owner_and_repo() {
        let got = translate(FIXTURE).unwrap();
        let patterns: Vec<&str> = got.rules.iter().map(|r| r.pattern.as_str()).collect();
        assert_eq!(patterns, ["", "acme/*", "acme/big", "acme/tool", "acme/web"]);
    }

    #[test]
    fn rule_fields_map_and_the_rest_is_reported() {
        let got = translate(FIXTURE).unwrap();
        assert_eq!(got.rules[0].branch_template.as_deref(), Some("me/{slug}"));
        assert_eq!(got.rules[0].setup, ["setup all"]);
        assert_eq!(got.rules[0].terminals, None, "the agent window is the agent terminal");
        assert_eq!(got.rules[2].clone_strategy, Some(CloneStrategy::Worktree));
        assert_eq!(got.rules[4].setup, ["bun install", "if git remote get-url origin >/dev/null 2>&1; then ktrl drive init; fi", "bun run prepare"], "hive drive init becomes ktrl drive init");
        assert_eq!(got.rules[4].terminals, Some(vec![RuleTerminal { name: "dev".into(), command: Some("bun run dev".into()) }]));
        let report = got.dropped.join("\n");
        assert!(report.contains("max_recycled: 3"), "{report}");
        assert!(report.contains("max_recycled: 0"), "{report}");
        assert!(report.contains("agent window"), "{report}");
        assert!(report.contains("starts with them"), "{report}");
        assert!(report.contains("\".*[:/]acme/web\""), "{report}");
        assert!(report.contains("~/.config/hive"), "{report}");
        assert!(report.contains("imported as \"if git remote get-url origin >/dev/null 2>&1; then ktrl drive init; fi\""), "{report}");
        let prefix_line = got.dropped.iter().find(|d| d.starts_with("patterns without")).unwrap();
        assert!(!prefix_line.contains("acme/tool"), "an anchored pattern is exact in both: {prefix_line}");
    }

    #[test]
    fn what_cannot_be_mapped_is_reported_not_guessed() {
        let yaml = r#"
rules:
  - pattern: ".*[:/](acme|corp)/x$"
    commands: [a]
  - pattern: ".*[:/]acme/y$"
    branch_template: "{{ .Owner }}/{{ .Slug }}"
    clone_strategy: shallow
    clone_protocol: ssh
    recycle: [x]
    mystery: 1
"#;
        let got = translate(yaml).unwrap();
        assert_eq!(got.rules.len(), 1, "a rule whose pattern cannot be mapped is skipped, not matched too widely");
        assert_eq!(got.rules[0].branch_template, None);
        assert_eq!(got.rules[0].clone_strategy, None);
        let report = got.dropped.join("\n");
        for needle in ["rules[0] skipped", ".Owner", "shallow", "clone_protocol", "recycle", "mystery"] {
            assert!(report.contains(needle), "{needle} in {report}");
        }
    }

    #[test]
    fn a_file_with_neither_section_translates_to_nothing() {
        assert_eq!(translate("tmux: {}\n").unwrap(), Translation::default());
        assert!(translate("rules: 3").is_err());
    }

    #[test]
    fn the_translation_is_a_config_the_daemon_accepts() {
        let got = translate(FIXTURE).unwrap();
        crate::rules::validate(&got.rules, &got.agents).unwrap();
    }
}
