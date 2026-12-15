//! Per-repo setup rules: which rules match a repository, how they merge, and
//! the agent command line, branch name and terminals that follow.
//!
//! Merge order is file order. Scalar fields (`agent`, `branch_template`,
//! `clone_strategy`, each `copy_on_write` field) come from the last matching rule that sets them; `setup`
//! and `copy` append; `terminals` come from the last rule that sets them.

use std::collections::{BTreeMap, HashSet};

use ::workspaces::driver::{self, Launch};
use ktrlr_ops::agent::rules::{AgentProfile, AgentSource, AgentsConfig, MatchedRule, ResolvedAgent, Rule, RuleTerminal, RulesResolveOut};
use ktrlr_ops::agent::sessions::{CopyOnWrite, valid_terminal_name};
use sessions::remote;

use ktrlr_proto::glob::glob_match;

use crate::agent_sessions::DEFAULT_AGENT;

/// The canonical `owner/repo` of a remote: host and `.git` dropped. `owner/repo` itself is accepted as written. A remote with no owner and repository is "".
pub fn canonical(remote: &str) -> String {
    let remote = remote.trim();
    let owner_repo = remote::owner_repo(remote);
    if !owner_repo.is_empty() {
        return owner_repo;
    }
    let plain = remote.strip_suffix(".git").unwrap_or(remote);
    match plain.split_once('/') {
        Some((owner, repo)) if !owner.is_empty() && !repo.is_empty() && !repo.contains('/') && !plain.contains(':') && !plain.starts_with('.') => plain.to_owned(),
        _ => String::new(),
    }
}

/// Whether the rule's pattern covers `repo`, a canonical `owner/repo` or "" for no remote.
fn rule_matches(rule: &Rule, repo: &str) -> bool {
    if rule.pattern.is_empty() || rule.pattern == "*/*" {
        return true;
    }
    !repo.is_empty() && glob_match(&rule.pattern, repo, true)
}

/// Merges the rules that match `remote` (any spelling of it, or "").
pub fn resolve(rules: &[Rule], agents: &AgentsConfig, machine: &str, remote: &str) -> RulesResolveOut {
    let repo = canonical(remote);
    let mut matched = Vec::new();
    let mut agent: Option<&str> = None;
    let mut wrap = None;
    let (mut branch_template, mut clone_strategy, mut terminals) = (None, None, None);
    let (mut setup, mut copy) = (Vec::new(), Vec::new());
    let mut ship = sessions::ship::ShipLayer::default();
    let mut copy_on_write = CopyOnWrite::default();
    for (index, rule) in rules.iter().enumerate().filter(|(_, rule)| rule_matches(rule, &repo)) {
        matched.push(MatchedRule { index, pattern: rule.pattern.clone() });
        agent = rule.agent.as_deref().or(agent);
        wrap = rule.wrap.clone().or(wrap);
        branch_template = rule.branch_template.clone().or(branch_template);
        clone_strategy = rule.clone_strategy.or(clone_strategy);
        copy_on_write = rule.copy_on_write.over(copy_on_write);
        terminals = rule.terminals.clone().or(terminals);
        setup.extend(rule.setup.iter().cloned());
        copy.extend(rule.copy.iter().cloned());
        if let Some(layer) = &rule.ship {
            ship = ship.merged(layer);
        }
    }
    let (name, source) = match (agent, agents.default.as_deref()) {
        (Some(name), _) => (name, AgentSource::Rule),
        (None, Some(name)) => (name, AgentSource::Default),
        (None, None) => (DEFAULT_AGENT, AgentSource::Builtin),
    };
    let agent = ResolvedAgent { name: name.to_owned(), source, command: agent_command(agents, name), profile: agents.profiles.contains_key(name) };
    RulesResolveOut { machine: machine.to_owned(), repo, matched, agent, wrap, branch_template, clone_strategy, copy_on_write, setup, copy, terminals, ship }
}

/// The command line for an agent named `name`: a profile's command with its env and flags, else `name` itself as a command line.
pub fn agent_command(agents: &AgentsConfig, name: &str) -> String {
    match agents.profiles.get(name) {
        Some(profile) => profile_command(profile),
        None => name.to_owned(),
    }
}

fn profile_command(profile: &AgentProfile) -> String {
    let env = profile.env.iter().map(|(key, value)| (key.clone(), value.clone())).collect();
    let launch = Launch { line: Some(&profile.command), env, flags: &profile.flags, ..Launch::default() };
    launch.build(driver::plain()).expect("a build fails only over a permission level, and none is asked").line(shell_word)
}

/// A word for the line the login shell runs: PowerShell's quoting on Windows (`powershell.rs`), POSIX elsewhere.
pub(crate) fn shell_word(word: &str) -> String {
    if cfg!(windows) {
        return crate::powershell::word(word);
    }
    let plain = !word.is_empty() && word.chars().all(|c| c.is_ascii_alphanumeric() || "_@%+=:,./-".contains(c));
    if plain { word.to_owned() } else { format!("'{}'", word.replace('\'', "'\\''")) }
}

/// What a branch template can name.
pub struct BranchParts<'a> {
    pub slug: &'a str,
    pub name: &'a str,
    pub owner: &'a str,
    pub repo: &'a str,
}

const PLACEHOLDERS: [&str; 4] = ["slug", "name", "owner", "repo"];

/// Checks the placeholders of a branch template.
pub fn check_branch_template(template: &str) -> Result<(), String> {
    expand(template, |_| Some(String::new())).map(drop)
}

fn expand(template: &str, value: impl Fn(&str) -> Option<String>) -> Result<String, String> {
    let mut out = String::new();
    let mut rest = template;
    while let Some(open) = rest.find(['{', '}']) {
        out.push_str(&rest[..open]);
        if rest[open..].starts_with('}') {
            return Err(format!("branch template {template:?} has a `}}` with no `{{`"));
        }
        let Some(close) = rest[open..].find('}') else { return Err(format!("branch template {template:?} has a `{{` with no `}}`")) };
        let key = &rest[open + 1..open + close];
        match value(key).filter(|_| PLACEHOLDERS.contains(&key)) {
            Some(text) => out.push_str(&text),
            None => return Err(format!("branch template {template:?}: {{{key}}} is not a placeholder; use {}", PLACEHOLDERS.map(|p| format!("{{{p}}}")).join(", "))),
        }
        rest = &rest[open + close + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

/// The branch name a template gives. `name` is the session name with every run of characters a branch cannot hold turned into one `-`.
pub fn render_branch(template: &str, parts: &BranchParts) -> Result<String, String> {
    let name = sanitize(parts.name);
    let branch = expand(template, |key| {
        Some(match key {
            "slug" => parts.slug.to_owned(),
            "name" => name.clone(),
            "owner" => parts.owner.to_owned(),
            "repo" => parts.repo.to_owned(),
            _ => return None,
        })
    })?;
    valid_branch(&branch).map(|()| branch)
}

/// What a branch the template makes starts with, whatever the session is called: the template up to its first `{slug}` or
/// `{name}`, with `{owner}` and `{repo}` filled in. None when that is nothing, or the template names neither.
pub(crate) fn branch_prefix(template: &str, owner: &str, repo: &str) -> Option<String> {
    const MARK: &str = "\u{0}";
    let marked = expand(template, |key| {
        Some(match key {
            "slug" | "name" => MARK.to_owned(),
            "owner" => owner.to_owned(),
            "repo" => repo.to_owned(),
            _ => return None,
        })
    })
    .ok()?;
    let (prefix, _) = marked.split_once(MARK)?;
    (!prefix.is_empty()).then(|| prefix.to_owned())
}

fn sanitize(name: &str) -> String {
    let mut out = String::new();
    for c in name.trim().chars() {
        if c.is_ascii_alphanumeric() || "_./".contains(c) || c == '-' {
            out.push(c);
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_matches('-').to_owned()
}

/// The rules of `git check-ref-format --branch`, enough to refuse a name before git does.
pub(crate) fn valid_branch(branch: &str) -> Result<(), String> {
    let bad = |why: &str| Err(format!("branch {branch:?} {why}"));
    if branch.is_empty() {
        return bad("is empty");
    }
    if branch.starts_with(['/', '-', '.']) || branch.ends_with(['/', '.']) {
        return bad("cannot start with `/`, `-` or `.`, or end with `/` or `.`");
    }
    if branch.contains("//") || branch.contains("..") || branch.contains("@{") || branch == "@" {
        return bad("cannot hold `//`, `..` or `@{`");
    }
    if branch.chars().any(|c| c.is_control() || c.is_whitespace() || "~^:?*[\\".contains(c)) {
        return bad("holds a character git refuses");
    }
    if branch.split('/').any(|part| part.starts_with('.') || part.ends_with(".lock")) {
        return bad("has a part that starts with `.` or ends with `.lock`");
    }
    Ok(())
}

/// Checks the `rules` and `agents` of a config file. The first problem is the error.
pub fn validate(rules: &[Rule], agents: &AgentsConfig) -> Result<(), String> {
    for (name, profile) in &agents.profiles {
        if name.trim().is_empty() || name.contains(char::is_whitespace) {
            return Err(format!("agents.profiles has the name {name:?}: use a name with no spaces"));
        }
        if profile.command.trim().is_empty() {
            return Err(format!("agents.profiles.{name}.command is empty"));
        }
        if let Some(key) = profile.env.keys().find(|k| !valid_env_name(k)) {
            return Err(format!("agents.profiles.{name}.env has the name {key:?}: use letters, digits and _, not starting with a digit"));
        }
    }
    for (name, settings) in &agents.settings {
        if name.is_empty() || !name.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'-' | b'_')) {
            return Err(format!("agents.settings has the driver name {name:?}: use lowercase letters, digits, - and _"));
        }
        if let Some(level) = settings.permission.as_deref().filter(|level| !::workspaces::permissions::LEVELS.contains(level)) {
            return Err(format!("agents.settings.{name}.permission {level:?} is not ask, auto or full"));
        }
    }
    if agents.default.as_deref().is_some_and(|d| d.trim().is_empty()) {
        return Err("agents.default is empty".into());
    }
    for (i, rule) in rules.iter().enumerate() {
        let at = |field: &str| format!("rules[{i}].{field}");
        if rule.agent.as_deref().is_some_and(|a| a.trim().is_empty()) {
            return Err(format!("{} is empty", at("agent")));
        }
        if let Some(template) = &rule.branch_template {
            check_branch_template(template).map_err(|e| format!("{}: {e}", at("branch_template")))?;
        }
        if let Some(j) = rule.setup.iter().position(|c| c.trim().is_empty()) {
            return Err(format!("{} is empty", at(&format!("setup[{j}]"))));
        }
        for (j, glob) in rule.copy.iter().enumerate() {
            copy_glob_error(glob).map_or(Ok(()), |why| Err(format!("{}: {why}", at(&format!("copy[{j}]")))))?;
        }
        if let Some(ship) = &rule.ship {
            ship.check().map_err(|e| format!("{}.{e}", at("ship")))?;
        }
        let mut seen = HashSet::new();
        for (j, terminal) in rule.terminals.iter().flatten().enumerate() {
            if !valid_terminal_name(&terminal.name) {
                return Err(format!("{}: name {:?} must use letters, digits, - and _, up to 40", at(&format!("terminals[{j}]")), terminal.name));
            }
            if !seen.insert(terminal.name.as_str()) {
                return Err(format!("{}: terminal {:?} is named twice", at("terminals"), terminal.name));
            }
            if terminal.command.as_deref().is_some_and(|c| c.trim().is_empty()) {
                return Err(format!("{} is empty", at(&format!("terminals[{j}].command"))));
            }
        }
    }
    Ok(())
}

pub(crate) fn valid_env_name(name: &str) -> bool {
    !name.is_empty() && !name.starts_with(|c: char| c.is_ascii_digit()) && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Why a copy glob is refused: it must name files inside the repository.
pub fn copy_glob_error(glob: &str) -> Option<String> {
    if glob.trim().is_empty() {
        return Some("is empty".into());
    }
    if glob.starts_with('/') || glob.starts_with('~') || glob.split('/').any(|part| part == "..") {
        return Some(format!("{glob:?} must be relative to the repository root and stay inside it"));
    }
    None
}

/// The terminals a session starts: the names of `explicit` when given, else the rule's, else one `shell`. The second answer maps a name to its command.
pub fn launch_terminals(explicit: &[String], rule: Option<&[RuleTerminal]>, default_shell: &str) -> (Vec<String>, BTreeMap<String, String>) {
    if !explicit.is_empty() {
        return (explicit.to_vec(), BTreeMap::new());
    }
    match rule {
        Some(terminals) => (terminals.iter().map(|t| t.name.clone()).collect(), terminals.iter().filter_map(|t| t.command.clone().map(|c| (t.name.clone(), c))).collect()),
        None => (vec![default_shell.to_owned()], BTreeMap::new()),
    }
}

#[cfg(test)]
mod tests {
    use ktrlr_ops::agent::sessions::CloneStrategy;

    use super::*;

    #[test]
    fn a_branch_prefix_is_the_template_before_the_session_s_own_part() {
        assert_eq!(branch_prefix("hay-kot/{slug}", "grafana", "app").as_deref(), Some("hay-kot/"));
        assert_eq!(branch_prefix("{owner}/{repo}-{name}", "grafana", "app").as_deref(), Some("grafana/app-"));
        assert_eq!(branch_prefix("{slug}", "grafana", "app"), None, "nothing before the session's part");
        assert_eq!(branch_prefix("fixed-name", "grafana", "app"), None, "a template with no session part has no prefix");
    }

    fn rule(pattern: &str) -> Rule {
        Rule { pattern: pattern.into(), ..Rule::default() }
    }

    fn resolve_for(rules: &[Rule], remote: &str) -> RulesResolveOut {
        resolve(rules, &AgentsConfig::default(), "local", remote)
    }

    #[test]
    fn a_remote_is_reduced_to_owner_and_repo() {
        for remote in ["git@github.com:grafana/loki.git", "https://github.com/grafana/loki", "ssh://git@host:2222/grafana/loki.git", "grafana/loki"] {
            assert_eq!(canonical(remote), "grafana/loki", "{remote}");
        }
        assert_eq!(canonical(""), "");
        assert_eq!(canonical("/srv/git/thing"), "");
    }

    #[test]
    fn the_catch_all_matches_a_repo_with_no_remote_and_a_pattern_does_not() {
        let rules = [rule(""), rule("grafana/*"), rule("*/*")];
        let none = resolve_for(&rules, "");
        assert_eq!(none.matched.iter().map(|m| m.index).collect::<Vec<_>>(), [0, 2]);
        assert_eq!(none.repo, "");
        let some = resolve_for(&rules, "git@github.com:grafana/loki.git");
        assert_eq!(some.matched.iter().map(|m| m.index).collect::<Vec<_>>(), [0, 1, 2]);
    }

    #[test]
    fn ship_keys_take_the_last_matching_rule_that_sets_them() {
        let layer = |json: &str| Some(serde_json::from_str::<sessions::ship::ShipLayer>(json).unwrap());
        let rules = [
            Rule { ship: layer(r#"{"max_fix_rounds": 5, "watch": {"checks": "notify", "reviews": "notify"}}"#), ..rule("") },
            Rule { ship: layer(r#"{"watch": {"checks": "agent"}}"#), ..rule("acme/*") },
            Rule { ship: layer(r#"{"max_fix_rounds": 1}"#), ..rule("other/*") },
        ];
        let got = resolve_for(&rules, "git@github.com:acme/app.git").ship;
        assert_eq!(got, layer(r#"{"max_fix_rounds": 5, "watch": {"checks": "agent", "reviews": "notify"}}"#).unwrap());
        assert!(validate(&[Rule { ship: layer(r#"{"max_fix_rounds": 50}"#), ..rule("") }], &AgentsConfig::default()).unwrap_err().contains("rules[0].ship.max_fix_rounds"));
    }

    #[test]
    fn scalars_take_the_last_match_and_lists_append_in_file_order() {
        let rules = [
            Rule {
                branch_template: Some("hay/{slug}".into()),
                setup: vec!["hive drive init".into()],
                copy: vec![".env".into()],
                clone_strategy: Some(CloneStrategy::Full),
                agent: Some("claude".into()),
                ..rule("")
            },
            Rule { setup: vec!["mise trust".into()], ..rule("grafana/*") },
            Rule { clone_strategy: Some(CloneStrategy::Worktree), agent: Some("pi".into()), setup: vec!["task setup".into()], copy: vec!["*.local".into()], ..rule("grafana/loki") },
            Rule { setup: vec!["never".into()], ..rule("other/*") },
        ];
        let got = resolve_for(&rules, "https://github.com/grafana/loki");
        assert_eq!(got.setup, ["hive drive init", "mise trust", "task setup"]);
        assert_eq!(got.copy, [".env", "*.local"]);
        assert_eq!(got.clone_strategy, Some(CloneStrategy::Worktree));
        assert_eq!(got.branch_template.as_deref(), Some("hay/{slug}"), "a later rule that sets nothing keeps the earlier value");
        assert_eq!((got.agent.name.as_str(), got.agent.source), ("pi", AgentSource::Rule));
        assert_eq!(got.matched.iter().map(|m| m.index).collect::<Vec<_>>(), [0, 1, 2]);
    }

    #[test]
    fn each_copy_on_write_field_takes_the_last_rule_that_sets_it() {
        let cow = |full, worktree| CopyOnWrite { full, worktree };
        let rules = [Rule { copy_on_write: cow(Some(true), Some(true)), ..rule("") }, Rule { copy_on_write: cow(None, Some(false)), ..rule("grafana/*") }, rule("grafana/loki")];
        assert_eq!(resolve_for(&rules, "grafana/loki").copy_on_write, cow(Some(true), Some(false)));
        assert_eq!(resolve_for(&rules, "acme/app").copy_on_write, cow(Some(true), Some(true)));
        assert_eq!(resolve_for(&[rule("")], "acme/app").copy_on_write, CopyOnWrite::default(), "off unless a rule says");
    }

    #[test]
    fn terminals_come_from_the_last_rule_that_sets_them() {
        let terminal = |name: &str| RuleTerminal { name: name.into(), command: Some("make".into()) };
        let rules = [Rule { terminals: Some(vec![terminal("a")]), ..rule("") }, Rule { terminals: Some(vec![terminal("b"), terminal("c")]), ..rule("x/*") }, rule("x/y")];
        let names = |got: RulesResolveOut| got.terminals.map(|t| t.into_iter().map(|t| t.name).collect::<Vec<_>>());
        assert_eq!(names(resolve_for(&rules, "x/y")), Some(vec!["b".into(), "c".into()]));
        assert_eq!(names(resolve_for(&rules, "z/y")), Some(vec!["a".into()]));
        assert_eq!(names(resolve_for(&[rule("")], "z/y")), None);
    }

    #[test]
    fn the_agent_follows_rule_then_default_then_claude() {
        let mut agents = AgentsConfig::default();
        agents.profiles.insert("claude".into(), AgentProfile { command: "claude".into(), flags: vec!["--dangerously-skip-permissions".into()], env: BTreeMap::from([("A".into(), "x y".into())]) });
        let by_default = resolve(&[], &agents, "local", "a/b");
        assert_eq!(
            (by_default.agent.source, by_default.agent.command.as_str(), by_default.agent.profile),
            (AgentSource::Builtin, "A='x y' claude --dangerously-skip-permissions", true),
            "the built-in name is a profile when one has it"
        );

        agents.default = Some("pi".into());
        let rules = [Rule { agent: Some("claude".into()), ..rule("a/*") }];
        let ruled = resolve(&rules, &agents, "local", "a/b");
        assert_eq!((ruled.agent.source, ruled.agent.name.as_str()), (AgentSource::Rule, "claude"));
        let other = resolve(&rules, &agents, "local", "c/d");
        assert_eq!(
            (other.agent.source, other.agent.name.as_str(), other.agent.command.as_str(), other.agent.profile),
            (AgentSource::Default, "pi", "pi", false),
            "a name with no profile is a command line"
        );
    }

    #[test]
    fn a_branch_template_fills_its_placeholders() {
        let parts = BranchParts { slug: "fix-menu", name: "Fix the menu!", owner: "grafana", repo: "loki" };
        assert_eq!(render_branch("hay-kot/{slug}", &parts).unwrap(), "hay-kot/fix-menu");
        assert_eq!(render_branch("{owner}-{repo}/{name}", &parts).unwrap(), "grafana-loki/Fix-the-menu");
        assert!(render_branch("{nope}", &parts).unwrap_err().contains("not a placeholder"));
        assert!(render_branch("a/{slug", &parts).is_err());
        assert!(render_branch("a}", &parts).is_err());
        assert!(render_branch("{owner}//{repo}", &BranchParts { owner: "", ..parts }).unwrap_err().contains("branch"), "an empty part is refused before git sees it");
        assert!(check_branch_template("x/{slug}").is_ok());
    }

    #[test]
    fn validation_names_the_bad_field() {
        let agents = AgentsConfig::default();
        let bad = |rule: Rule| validate(&[rule], &agents).unwrap_err();
        assert!(bad(Rule { branch_template: Some("{x}".into()), ..rule("") }).contains("rules[0].branch_template"));
        assert!(bad(Rule { setup: vec![" ".into()], ..rule("") }).contains("rules[0].setup[0]"));
        assert!(bad(Rule { copy: vec!["../x".into()], ..rule("") }).contains("rules[0].copy[0]"));
        assert!(bad(Rule { copy: vec!["/etc/passwd".into()], ..rule("") }).contains("copy[0]"));
        let two = vec![RuleTerminal { name: "a".into(), command: None }, RuleTerminal { name: "a".into(), command: None }];
        assert!(bad(Rule { terminals: Some(two), ..rule("") }).contains("named twice"));
        assert!(bad(Rule { terminals: Some(vec![RuleTerminal { name: "a b".into(), command: None }]), ..rule("") }).contains("terminals[0]"));
        let broken = AgentsConfig { profiles: BTreeMap::from([("x".into(), AgentProfile { command: " ".into(), flags: vec![], env: BTreeMap::new() })]), ..AgentsConfig::default() };
        assert!(validate(&[], &broken).unwrap_err().contains("agents.profiles.x.command"));
        assert!(validate(&[rule("grafana/*"), Rule { copy: vec![".env".into()], ..rule("") }], &agents).is_ok());
    }

    #[test]
    fn explicit_terminals_win_over_the_rule() {
        let rule = [RuleTerminal { name: "dev".into(), command: Some("npm run dev".into()) }];
        assert_eq!(launch_terminals(&["a".into()], Some(&rule), "shell"), (vec!["a".to_owned()], BTreeMap::new()));
        assert_eq!(launch_terminals(&[], Some(&rule), "shell"), (vec!["dev".to_owned()], BTreeMap::from([("dev".to_owned(), "npm run dev".to_owned())])));
        assert_eq!(launch_terminals(&[], None, "shell").0, ["shell"]);
    }
}
