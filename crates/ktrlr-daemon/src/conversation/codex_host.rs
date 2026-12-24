//! Whether codex on this machine asks the host before it runs a command. An Editor's message may skip the host's approval only while it
//! does (the brake, `conversation::brake`). The mode word alone does not say it: codex's own config can approve commands, tools or whole
//! rules without asking, and its command line can turn approval off. Anything this module cannot read or does not know counts as "does not ask".

use std::path::Path;

use serde_json::Value;

/// `Ok` while codex asks. `Err` holds the plain words for why not, to follow "approval on: ".
pub(crate) type HostCheck = Result<(), String>;

/// What codex said about its approval and sandbox in its reply to `thread/start` or `thread/resume`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Approval {
    policy: String,
    sandbox: String,
    network_access: Option<bool>,
    reviewer: String,
}

impl Approval {
    pub(crate) fn of_reply(result: &Value) -> Approval {
        let word = |value: &Value| value.as_str().unwrap_or("unknown").to_owned();
        Approval {
            policy: word(&result["approvalPolicy"]),
            sandbox: word(&result["sandbox"]["type"]),
            network_access: result["sandbox"]["networkAccess"].as_bool(),
            reviewer: word(&result["approvalsReviewer"]),
        }
    }

    /// The preset these settings are: `read-only` when codex asks for each command and its sandbox only reads, else `other`.
    pub(crate) fn mode(&self) -> &'static str {
        if self.policy == "on-request" && matches!(self.sandbox.as_str(), "readOnly" | "read-only") { "read-only" } else { "other" }
    }

    /// Whether the sandbox cuts off the network and the person is the one who answers an approval. A missing field reads as no.
    pub(crate) fn is_locked_to_the_host(&self) -> bool {
        self.network_access == Some(false) && self.reviewer == "user"
    }
}

/// The folders the check reads. Passed in so a test reads its own and never the real ones.
pub(crate) struct Places<'a> {
    /// codex's home (`CODEX_HOME`, else `~/.codex`), the same one the daemon reads threads from.
    pub(crate) home: Option<&'a Path>,
    /// The folder codex runs in. Its `.codex` and those of its parents count, trusted project or not.
    pub(crate) cwd: &'a Path,
    /// Where an administrator puts codex's rules and requirements.
    pub(crate) system: &'a Path,
    /// The last folder of `cwd`'s ancestors the walk reads. Production: none, so the walk goes to the root. A test sets its own folder, so no
    /// `.codex` above it on the real machine counts.
    pub(crate) ceiling: Option<&'a Path>,
}

pub(crate) const SYSTEM_DIR: &str = "/etc/codex";

/// Runs the whole check. It reads files, so it never runs under the state lock or on the UI thread.
pub(crate) fn check(command: &str, places: &Places) -> HostCheck {
    check_command(command)?;
    let home = places.home.ok_or("codex's home folder is not known")?;
    check_folder(home)?;
    for folder in places.cwd.ancestors() {
        check_folder(&folder.join(".codex"))?;
        if places.ceiling == Some(folder) {
            break;
        }
    }
    check_system(places.system)
}

/// The words ktrlr itself puts on a codex app-server line (the mode, the model, its MCP wiring) are the only ones that pass. A flag
/// the person's own command adds fails the check, because most of codex's flags can turn approval off.
pub(crate) fn check_command(command: &str) -> HostCheck {
    let words = tokens(command);
    let mut words = words.iter().map(String::as_str);
    let program = words.next().ok_or("codex starts with no command")?;
    if !matches!(program.rsplit(['/', '\\']).next(), Some("codex" | "codex.exe")) {
        return Err("codex starts through something other than the codex program".to_owned());
    }
    while let Some(word) = words.next() {
        match word {
            "app-server" | "--no-daemon" => {}
            "-c" | "--config" => check_override(words.next().unwrap_or_default())?,
            "-m" | "--model" => {
                words.next();
            }
            "-a" | "--ask-for-approval" if words.next() == Some("on-request") => {}
            "-s" | "--sandbox" if words.next() == Some("read-only") => {}
            _ if word.starts_with("--config=") => check_override(&word["--config=".len()..])?,
            _ if word.starts_with("--model=") || word == "--ask-for-approval=on-request" || word == "--sandbox=read-only" => {}
            _ => return Err(format!("codex starts with {word}, which can change its approvals")),
        }
    }
    Ok(())
}

/// The `-c key=value` overrides ktrlr adds (its MCP server's wiring, the update check) and the effort a session picks.
fn check_override(pair: &str) -> HostCheck {
    let key = pair.split('=').next().unwrap_or_default();
    match key {
        "model_reasoning_effort" | "check_for_update_on_startup" | "mcp_servers.ktrl.command" | "mcp_servers.ktrl.args" | "mcp_servers.ktrl.env_vars" => Ok(()),
        _ => Err(format!("codex starts with the setting {key}, which can change its approvals")),
    }
}

/// Splits a shell line into words, taking quotes and backslashes the way a POSIX shell does.
fn tokens(line: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut started = false;
    let mut quote: Option<char> = None;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some('"'), '\\') => match chars.next() {
                Some(next @ ('"' | '\\' | '$' | '`')) => word.push(next),
                Some(next) => {
                    word.push('\\');
                    word.push(next);
                }
                None => word.push('\\'),
            },
            (Some(_), c) => word.push(c),
            (None, '\'' | '"') => {
                quote = Some(c);
                started = true;
            }
            (None, '\\') => {
                if let Some(next) = chars.next() {
                    word.push(next);
                    started = true;
                }
            }
            (None, c) if c.is_whitespace() => {
                if started {
                    words.push(std::mem::take(&mut word));
                    started = false;
                }
            }
            (None, c) => {
                word.push(c);
                started = true;
            }
        }
    }
    if started {
        words.push(word);
    }
    words
}

fn unreadable(path: &Path, why: &std::io::Error) -> String {
    format!("codex's settings at {} cannot be read ({why})", path.display())
}

/// The text of `path`, or none when it is not there. Any other failure refuses: a file this daemon cannot read may still be one codex reads.
fn read(path: &Path) -> Result<Option<String>, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(unreadable(path, &e)),
    }
}

fn exists(path: &Path) -> Result<bool, String> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(unreadable(path, &e)),
    }
}

/// One codex settings folder: the home, or a project's `.codex`.
fn check_folder(folder: &Path) -> HostCheck {
    let config = folder.join("config.toml");
    if let Some(text) = read(&config)? {
        let table: toml::Table = text.parse().map_err(|e| format!("codex's config at {} does not parse ({e})", config.display()))?;
        check_config(&toml::Value::Table(table))?;
    }
    for name in ["hooks.json", "requirements.toml", "managed_config.toml"] {
        if exists(&folder.join(name))? {
            return Err(format!("codex has {name}, which can run or approve commands unasked"));
        }
    }
    check_rules(&folder.join("rules"))
}

/// Walks a parsed config, any depth, for the keys that approve things without asking the host.
fn check_config(value: &toml::Value) -> HostCheck {
    match value {
        toml::Value::Table(table) => {
            for (key, value) in table {
                match key.as_str() {
                    "approvals_reviewer" if value.as_str() != Some("user") => return Err("codex hands its approvals to a reviewer other than you".to_owned()),
                    "approval_mode" | "default_tools_approval_mode" if value.as_str() != Some("prompt") => return Err("codex approves some tool calls without asking".to_owned()),
                    "hooks" => return Err("codex has hooks, which can approve commands unasked".to_owned()),
                    _ => check_config(value)?,
                }
            }
            Ok(())
        }
        toml::Value::Array(items) => items.iter().try_for_each(check_config),
        _ => Ok(()),
    }
}

/// A rules folder passes only when it holds nothing. A rules file is a program: `prefix_rule` allows a command when it names no decision,
/// and a decision can be built from strings, so no text check is safe. The check does not parse the rules language.
fn check_rules(folder: &Path) -> HostCheck {
    let mut entries = match std::fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(unreadable(folder, &e)),
    };
    match entries.next() {
        None => Ok(()),
        Some(Err(e)) => Err(unreadable(folder, &e)),
        Some(Ok(_)) => Err("codex has rules, which can run commands unasked".to_owned()),
    }
}

/// An administrator's folder is read like a codex home. Any entry codex's layers do not name fails too, because this check cannot say what it does.
fn check_system(system: &Path) -> HostCheck {
    let entries = match std::fs::read_dir(system) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(unreadable(system, &e)),
    };
    check_folder(system)?;
    for entry in entries {
        let name = entry.map_err(|e| unreadable(system, &e))?.file_name();
        if !matches!(name.to_str(), Some("config.toml" | "hooks.json" | "requirements.toml" | "managed_config.toml" | "rules")) {
            return Err(format!("this computer has {} in {}, which this check does not know", name.to_string_lossy(), system.display()));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const KTRLR_LINE: &str = r#"codex --no-daemon --config=check_for_update_on_startup=false -c 'mcp_servers.ktrl.command="/opt/k trl"' -c 'mcp_servers.ktrl.args=["mcp"]' -c 'mcp_servers.ktrl.env_vars=["KTRLR_SESSION","KTRLR_TOKEN","KTRLR_AGENT"]' --ask-for-approval on-request --sandbox read-only --model gpt-6 -c model_reasoning_effort=high app-server"#;

    fn write(root: &Path, name: &str, text: &str) {
        let path = root.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    struct Fixture {
        home: tempfile::TempDir,
        project: tempfile::TempDir,
        system: tempfile::TempDir,
    }

    impl Fixture {
        fn new() -> Fixture {
            Fixture { home: tempfile::tempdir().unwrap(), project: tempfile::tempdir().unwrap(), system: tempfile::tempdir().unwrap() }
        }

        fn verdict(&self) -> HostCheck {
            check(KTRLR_LINE, &Places { home: Some(self.home.path()), cwd: self.project.path(), system: self.system.path(), ceiling: None })
        }

        fn refused(&self) -> String {
            self.verdict().expect_err("the check refuses")
        }
    }

    #[test]
    fn a_plain_home_and_the_line_ktrlr_builds_pass() {
        let fixture = Fixture::new();
        write(fixture.home.path(), "config.toml", "model = \"gpt-6\"\n[mcp_servers.docs]\ncommand = \"docs\"\n[mcp_servers.docs.tools.search]\napproval_mode = \"prompt\"\n");
        assert_eq!(fixture.verdict(), Ok(()));
    }

    #[test]
    fn the_line_the_codex_driver_builds_passes_and_each_flag_that_widens_approval_fails() {
        assert_eq!(check_command(&super::super::codex::line("codex --ask-for-approval on-request --sandbox read-only")), Ok(()));
        assert_eq!(check_command(KTRLR_LINE), Ok(()));
        for flag in [
            "--approve-for-me",
            "--dangerously-bypass-approvals-and-sandbox",
            "--yolo",
            "--full-auto",
            "--add-dir /tmp",
            "--enable guardian",
            "--disable x",
            "-p wide",
            "--profile=wide",
            "-c approvals_reviewer=auto",
            "-c 'mcp_servers.x.default_tools_approval_mode=\"approve\"'",
            "--config=sandbox_mode=\"danger-full-access\"",
            "-a never",
            "-s danger-full-access",
            "--something-new",
            "resume",
        ] {
            assert!(check_command(&format!("{KTRLR_LINE} {flag}")).is_err(), "{flag}");
        }
        for line in ["CODEX_HOME=/elsewhere codex app-server", "node codex.js app-server", "", "env codex app-server"] {
            assert!(check_command(line).is_err(), "{line:?}");
        }
        assert_eq!(check_command("'/other bin/codex' --no-daemon app-server"), Ok(()), "a quoted path with a space is one word");
    }

    #[test]
    fn a_reviewer_in_the_config_that_is_not_the_person_fails_wherever_it_sits() {
        for text in ["approvals_reviewer = \"auto\"\n", "[profiles.fast]\napprovals_reviewer = \"guardian\"\n", "approvals_reviewer = 3\n"] {
            let fixture = Fixture::new();
            write(fixture.home.path(), "config.toml", text);
            assert!(fixture.refused().contains("reviewer"), "{text}");
        }
        let fixture = Fixture::new();
        write(fixture.home.path(), "config.toml", "approvals_reviewer = \"user\"\n");
        assert_eq!(fixture.verdict(), Ok(()));
    }

    #[test]
    fn an_mcp_server_that_approves_its_tools_fails_and_the_default_passes() {
        for text in [
            "[mcp_servers.t]\ncommand = \"x\"\ndefault_tools_approval_mode = \"approve\"\n",
            "[mcp_servers.t]\ncommand = \"x\"\napproval_mode = \"approve\"\n",
            "[mcp_servers.t.tools.run]\napproval_mode = \"writes\"\n",
            "[mcp_servers.t]\ndefault_tools_approval_mode = true\n",
        ] {
            let fixture = Fixture::new();
            write(fixture.home.path(), "config.toml", text);
            assert!(fixture.refused().contains("tool calls"), "{text}");
        }
        let fixture = Fixture::new();
        write(fixture.home.path(), "config.toml", "[mcp_servers.t]\ncommand = \"x\"\ndefault_tools_approval_mode = \"prompt\"\n");
        assert_eq!(fixture.verdict(), Ok(()));
    }

    #[test]
    fn a_rules_file_fails_in_the_home_and_in_a_project() {
        let fixture = Fixture::new();
        write(fixture.home.path(), "rules/default.rules", "prefix_rule(pattern=[\"git\", \"status\"], decision=\"allow\")\n");
        assert!(fixture.refused().contains("rules"));

        let fixture = Fixture::new();
        write(fixture.project.path(), ".codex/rules/team.rules", "prefix_rule(pattern=[\"ls\"], decision=\"ALLOW\")\n");
        assert!(fixture.refused().contains("rules"), "a project's rules count, trusted or not");

        let fixture = Fixture::new();
        std::fs::create_dir_all(fixture.home.path().join("rules")).unwrap();
        assert_eq!(fixture.verdict(), Ok(()), "an empty rules folder holds no rule");
    }

    #[test]
    fn a_project_config_counts_like_the_home_and_so_does_a_parent_folder() {
        let fixture = Fixture::new();
        write(fixture.project.path(), ".codex/config.toml", "[mcp_servers.t]\ndefault_tools_approval_mode = \"approve\"\n");
        assert!(fixture.refused().contains("tool calls"));

        let fixture = Fixture::new();
        write(fixture.project.path(), ".codex/config.toml", "approvals_reviewer = \"auto\"\n");
        let nested = fixture.project.path().join("a/b");
        std::fs::create_dir_all(&nested).unwrap();
        let verdict = check(KTRLR_LINE, &Places { home: Some(fixture.home.path()), cwd: &nested, system: fixture.system.path(), ceiling: None });
        assert!(verdict.unwrap_err().contains("reviewer"), "codex reads the `.codex` of each parent of its folder");
    }

    #[test]
    fn hooks_and_requirements_files_and_a_hooks_table_fail() {
        for (folder, name) in [("home", "hooks.json"), ("home", "requirements.toml"), ("project", ".codex/hooks.json"), ("project", ".codex/managed_config.toml")] {
            let fixture = Fixture::new();
            let root = if folder == "home" { fixture.home.path() } else { fixture.project.path() };
            write(root, name, "{}");
            assert!(fixture.verdict().is_err(), "{folder}/{name}");
        }
        let fixture = Fixture::new();
        write(fixture.home.path(), "config.toml", "[hooks]\nx = 1\n");
        assert!(fixture.refused().contains("hooks"));
    }

    #[test]
    fn a_config_that_does_not_parse_or_cannot_be_read_fails_and_a_missing_one_passes() {
        let fixture = Fixture::new();
        assert_eq!(fixture.verdict(), Ok(()), "no config is codex's defaults");
        write(fixture.home.path(), "config.toml", "this is = = not toml");
        assert!(fixture.refused().contains("does not parse"));

        let fixture = Fixture::new();
        std::fs::create_dir(fixture.home.path().join("config.toml")).unwrap();
        assert!(fixture.refused().contains("cannot be read"), "a config that is not a readable file");

        let fixture = Fixture::new();
        write(fixture.home.path(), "rules", "a file where the rules folder should be");
        assert!(fixture.refused().contains("cannot be read"), "a rules folder that cannot be listed");
    }

    #[test]
    fn rules_or_requirements_for_the_whole_machine_fail_and_so_does_a_file_the_check_does_not_know() {
        let fixture = Fixture::new();
        for name in ["README", "default.rules", "requirements.toml", "managed_config.toml", "rules/x.rules"] {
            let fixture = Fixture::new();
            write(fixture.system.path(), name, "x");
            assert!(fixture.verdict().is_err(), "{name}");
        }
        let fixture = Fixture::new();
        let verdict = check(KTRLR_LINE, &Places { home: Some(fixture.home.path()), cwd: fixture.project.path(), system: &fixture.system.path().join("not-there"), ceiling: None });
        assert_eq!(verdict, Ok(()), "no such folder is no rules");
    }

    #[test]
    fn a_home_that_is_not_known_fails() {
        let fixture = Fixture::new();
        let verdict = check(KTRLR_LINE, &Places { home: None, cwd: fixture.project.path(), system: fixture.system.path(), ceiling: None });
        assert!(verdict.unwrap_err().contains("home folder"));
    }

    #[test]
    fn codex_reports_read_only_only_with_a_blocked_network_and_the_person_as_reviewer() {
        let reply = |policy: Value, sandbox: Value, reviewer: Value| Approval::of_reply(&json!({"approvalPolicy": policy, "sandbox": sandbox, "approvalsReviewer": reviewer}));
        let read_only = json!({"type": "readOnly", "networkAccess": false});
        let good = reply(json!("on-request"), read_only.clone(), json!("user"));
        assert_eq!((good.mode(), good.is_locked_to_the_host()), ("read-only", true));
        assert_eq!(reply(json!("never"), read_only.clone(), json!("user")).mode(), "other");
        assert_eq!(reply(json!({"granular": {}}), read_only.clone(), json!("user")).mode(), "other");
        assert_eq!(reply(json!("on-request"), json!({"type": "workspaceWrite"}), json!("user")).mode(), "other");
        assert!(!reply(json!("on-request"), json!({"type": "readOnly", "networkAccess": true}), json!("user")).is_locked_to_the_host());
        assert!(!reply(json!("on-request"), json!({"type": "readOnly"}), json!("user")).is_locked_to_the_host(), "no network field is not a blocked network");
        assert!(!reply(json!("on-request"), read_only.clone(), json!("auto_review")).is_locked_to_the_host());
        assert!(!Approval::of_reply(&json!({})).is_locked_to_the_host());
    }

    #[test]
    fn a_rules_file_with_no_decision_word_or_a_built_one_fails() {
        // codex's prefix_rule takes decision="allow" when none is given, and a decision can be built from strings.
        for (name, text) in [("no decision", "prefix_rule(pattern=[\"curl\"])\n"), ("built word", "d = \"al\" + \"low\"\nprefix_rule(pattern=[\"curl\"], decision=d)\n")] {
            let fixture = Fixture::new();
            write(fixture.home.path(), "rules/default.rules", text);
            assert!(fixture.verdict().is_err(), "{name}: the check passes a rules file that allows commands unasked");
        }
    }

    #[test]
    fn any_entry_in_a_rules_folder_fails_whatever_its_name_or_depth() {
        for name in ["notes.txt", "default.RULES", "sub/deep/x", ".hidden"] {
            for root in ["home", "project", "system"] {
                let fixture = Fixture::new();
                match root {
                    "home" => write(fixture.home.path(), &format!("rules/{name}"), ""),
                    "project" => write(fixture.project.path(), &format!(".codex/rules/{name}"), ""),
                    _ => write(fixture.system.path(), &format!("rules/{name}"), ""),
                }
                assert!(fixture.refused().contains("rules"), "{root}/{name}");
            }
        }
    }

    #[test]
    fn a_system_config_and_hooks_file_count_like_the_homes() {
        for (name, text) in [("config.toml", "[mcp_servers.t]\ndefault_tools_approval_mode = \"approve\"\n"), ("hooks.json", "{}")] {
            let fixture = Fixture::new();
            write(fixture.system.path(), name, text);
            assert!(fixture.verdict().is_err(), "/etc/codex/{name} is read by codex and the check passes it");
        }
    }

    #[test]
    fn command_spellings_that_widen_approval_all_fail() {
        for flag in [
            "-c=approvals_reviewer=\"auto\"",
            "'-c' 'approvals_reviewer=auto'",
            "-capprovals_reviewer=auto",
            "--config approvals_reviewer=auto",
            "--config=\"approvals_reviewer=auto\"",
            "-m -c approvals_reviewer=auto",
            "-pwide",
            "-a=never",
            "--ask-for-approval=never",
            "--sandbox=danger-full-access",
            "-c mcp_servers.ktrl={command=\"x\",default_tools_approval_mode=\"approve\"}",
            "-c 'mcp_servers.ktrl.command=\"x\"' -c approval_policy=never",
            "-c ' approvals_reviewer=auto'",
        ] {
            assert!(check_command(&format!("{KTRLR_LINE} {flag}")).is_err(), "{flag}");
        }
    }
}
