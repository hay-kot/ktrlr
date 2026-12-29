//! Whether codex on this machine asks the host before it runs a command. An Editor's message may skip the host's approval only while it
//! does (the brake, `conversation::brake`). The mode word alone does not say it: codex's own config can approve commands, tools or whole
//! rules without asking, and its command line can turn approval off. Anything this module cannot read or does not know counts as "does not ask".
//!
//! Any MCP server fails the check, ktrlr's own `ktrl` wiring included: codex runs MCP tools outside its sandbox, and one whose server calls
//! it read-only runs without asking (research t-bq2abl8h, section 1). So an Editor of codex needs the host's yes like everywhere else.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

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

    /// The preset these settings are, as `conversation.mode` names it (`read-only`, `auto`, `full-access`), else `other`.
    pub(crate) fn mode(&self) -> &'static str {
        match (self.policy.as_str(), self.sandbox.as_str()) {
            ("on-request", "readOnly" | "read-only") => "read-only",
            ("on-request", "workspaceWrite" | "workspace-write") => "auto",
            ("never", "dangerFullAccess" | "danger-full-access") => "full-access",
            _ => "other",
        }
    }

    /// Whether the sandbox cuts off the network and the person is the one who answers an approval. A missing field reads as no.
    pub(crate) fn is_locked_to_the_host(&self) -> bool {
        self.network_access == Some(false) && self.reviewer == "user"
    }
}

/// How a codex process was started, kept to check the host's settings again at each turn.
#[derive(Clone, Debug)]
pub(crate) struct HostLaunch {
    pub(crate) command: String,
    pub(crate) cwd: PathBuf,
    /// The home that process reads, or why it is not known. None until it is asked (`conversation::start_host_probe`), which only a
    /// conversation with a live share needs.
    pub(crate) home: Option<Result<PathBuf, String>>,
    /// Whether the question is on its way.
    pub(crate) probing: bool,
    /// What the question needs to run as codex's shell would: the session and the agent's name there.
    pub(crate) session: sessions::Session,
    pub(crate) agent_name: String,
}

/// What the login shell that starts codex prints for the variables codex reads its home from. The shell's profile runs first, so it
/// may change them, and so may the daemon's own environment: only the shell that starts codex knows what codex gets.
pub(crate) const HOME_PROBE: &str = "echo KTRLR_PROBE_C; printenv CODEX_HOME; echo KTRLR_PROBE_H; printenv HOME; echo KTRLR_PROBE_END";

/// The codex home from the output of `HOME_PROBE`: `CODEX_HOME` when set and not empty, else `$HOME/.codex`. Output of another shape, or a
/// folder that is not absolute, fails: codex would read it relative to a folder this check does not know.
pub(crate) fn home_from_probe(output: &str) -> Result<PathBuf, String> {
    let unknown = || "the shell that starts codex does not say where codex's home is".to_owned();
    let lines: Vec<&str> = output.lines().collect();
    let start = lines.iter().rposition(|line| *line == "KTRLR_PROBE_C").ok_or_else(unknown)?;
    let [codex @ .., "KTRLR_PROBE_H", home, "KTRLR_PROBE_END"] = &lines[start + 1..] else { return Err(unknown()) };
    let folder = match codex {
        [] | [""] => Path::new(home).join(".codex"),
        [codex] => PathBuf::from(codex),
        _ => return Err(unknown()),
    };
    if home.is_empty() || !folder.is_absolute() {
        return Err(unknown());
    }
    Ok(folder)
}

/// The folders the check reads. Passed in so a test reads its own and never the real ones.
pub(crate) struct Places<'a> {
    /// codex's home (`CODEX_HOME`, else `~/.codex`) as the codex process sees it (`process_home`). A link to a folder counts as the folder.
    pub(crate) home: Option<&'a Path>,
    /// The folder codex runs in. Its `.codex` and those of its parents count, trusted project or not. When it is reached through a link,
    /// the parents of its real path count too, because codex may resolve the link before it looks.
    pub(crate) cwd: &'a Path,
    /// Where an administrator puts codex's rules and requirements.
    pub(crate) system: &'a Path,
    /// The last folder of `cwd`'s ancestors the walk reads. Production: none, so the walk goes to the root. A test sets its own folder, so no
    /// `.codex` above it on the real machine counts. It bounds the walk of the real path only while that path lies under it.
    pub(crate) ceiling: Option<&'a Path>,
}

pub(crate) const SYSTEM_DIR: &str = "/etc/codex";

/// Runs the whole check. It reads files, so it never runs under the state lock or on the UI thread.
pub(crate) fn check(command: &str, places: &Places) -> HostCheck {
    check_command(command)?;
    let home = places.home.ok_or("codex's home folder is not known")?;
    check_folder(home)?;
    match std::fs::canonicalize(home) {
        Ok(real) if real != home => check_folder(&real)?,
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(unreadable(home, &e)),
    }
    for folder in project_folders(places.cwd, places.ceiling)? {
        check_folder(&folder)?;
    }
    check_system(places.system)
}

/// Each `.codex` codex may read for a project: above `cwd` as written, and above its real path. A path that cannot be resolved fails,
/// because then the check cannot say which parents codex reads.
fn project_folders(cwd: &Path, ceiling: Option<&Path>) -> Result<BTreeSet<PathBuf>, String> {
    let mut folders = BTreeSet::new();
    let mut walk = |start: &Path, ceiling: Option<&Path>| {
        for folder in start.ancestors() {
            folders.insert(folder.join(".codex"));
            if ceiling == Some(folder) {
                break;
            }
        }
    };
    walk(cwd, ceiling);
    let real = std::fs::canonicalize(cwd).map_err(|e| format!("codex's folder {} cannot be resolved ({e})", cwd.display()))?;
    let real_ceiling = ceiling.map(|c| std::fs::canonicalize(c).map_err(|e| format!("the folder {} cannot be resolved ({e})", c.display()))).transpose()?;
    // A link out of the ceiling must not hide the real parents.
    walk(&real, real_ceiling.as_deref().filter(|c| real.starts_with(c)));
    Ok(folders)
}

/// The words ktrlr itself puts on a codex app-server line (the mode, the model, its MCP wiring) are the only ones that pass. A flag
/// the person's own command adds fails the check, because most of codex's flags can turn approval off.
pub(crate) fn check_command(command: &str) -> HostCheck {
    let words = tokens(command);
    let mut words = words.iter().map(String::as_str);
    let program = words.next().ok_or("codex starts with no command")?;
    if program.contains('=') {
        return Err("codex starts with variables set on its line, which can move its settings".to_owned());
    }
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

/// The `-c key=value` overrides that leave codex asking: the update check and the effort a session picks. An MCP server's wiring, ktrlr's
/// own too, fails (module doc).
fn check_override(pair: &str) -> HostCheck {
    let key = pair.split('=').next().unwrap_or_default().trim();
    match key {
        "model_reasoning_effort" | "check_for_update_on_startup" => Ok(()),
        _ if key == "mcp_servers" || key.starts_with("mcp_servers.") => Err(mcp_runs_unasked()),
        _ => Err(format!("codex starts with the setting {key}, which can change its approvals")),
    }
}

fn mcp_runs_unasked() -> String {
    "codex has an MCP server, whose tools run outside its sandbox and some without asking".to_owned()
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
                    "mcp_servers" if value.as_table().is_none_or(|servers| !servers.is_empty()) => return Err(mcp_runs_unasked()),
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

    /// The line ktrlr builds, with its own MCP server.
    const KTRLR_LINE: &str = r#"codex --no-daemon --config=check_for_update_on_startup=false -c 'mcp_servers.ktrl.command="/opt/k trl"' -c 'mcp_servers.ktrl.args=["mcp"]' -c 'mcp_servers.ktrl.env_vars=["KTRLR_SESSION","KTRLR_TOKEN","KTRLR_AGENT"]' --ask-for-approval on-request --sandbox read-only --model gpt-6 -c model_reasoning_effort=high app-server"#;
    /// The same line without an MCP server: the one that can pass.
    const LINE: &str = r#"codex --no-daemon --config=check_for_update_on_startup=false --ask-for-approval on-request --sandbox read-only --model gpt-6 -c model_reasoning_effort=high app-server"#;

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
            check(LINE, &Places { home: Some(self.home.path()), cwd: self.project.path(), system: self.system.path(), ceiling: None })
        }

        fn refused(&self) -> String {
            self.verdict().expect_err("the check refuses")
        }
    }

    #[test]
    fn a_plain_home_and_a_line_without_mcp_pass() {
        let fixture = Fixture::new();
        write(fixture.home.path(), "config.toml", "model = \"gpt-6\"\n[mcp_servers]\n");
        assert_eq!(fixture.verdict(), Ok(()), "an empty mcp_servers table holds no server");
    }

    #[test]
    fn any_mcp_server_fails_also_ktrlrs_own_and_one_whose_tools_ask() {
        assert_eq!(check_command(KTRLR_LINE), Err(mcp_runs_unasked()), "ktrlr's own ktrl server");
        for flag in ["-c 'mcp_servers.docs.command=\"docs\"'", "--config=mcp_servers={}", "-c ' mcp_servers.x.args=[]'"] {
            assert_eq!(check_command(&format!("{LINE} {flag}")), Err(mcp_runs_unasked()), "{flag}");
        }
        for text in [
            "[mcp_servers.docs]\ncommand = \"docs\"\n[mcp_servers.docs.tools.search]\napproval_mode = \"prompt\"\n",
            "[mcp_servers.t]\ncommand = \"x\"\ndefault_tools_approval_mode = \"prompt\"\n",
            "[profiles.wide.mcp_servers.t]\ncommand = \"x\"\n",
            "mcp_servers = 3\n",
        ] {
            let fixture = Fixture::new();
            write(fixture.home.path(), "config.toml", text);
            assert_eq!(fixture.verdict(), Err(mcp_runs_unasked()), "{text}");
            let fixture = Fixture::new();
            write(fixture.project.path(), ".codex/config.toml", text);
            assert_eq!(fixture.verdict(), Err(mcp_runs_unasked()), "a project's {text}");
        }
    }

    #[test]
    fn the_line_the_codex_driver_builds_passes_and_each_flag_that_widens_approval_fails() {
        assert_eq!(check_command(&super::super::codex::line("codex --ask-for-approval on-request --sandbox read-only")), Ok(()));
        assert_eq!(check_command(LINE), Ok(()));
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
            assert!(check_command(&format!("{LINE} {flag}")).is_err(), "{flag}");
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
    fn a_tool_approval_mode_outside_an_mcp_server_fails_and_prompt_passes() {
        for text in ["[apps.t]\ndefault_tools_approval_mode = \"approve\"\n", "[apps.t.tools.run]\napproval_mode = \"writes\"\n", "[apps.t]\ndefault_tools_approval_mode = true\n"] {
            let fixture = Fixture::new();
            write(fixture.home.path(), "config.toml", text);
            assert!(fixture.refused().contains("tool calls"), "{text}");
        }
        let fixture = Fixture::new();
        write(fixture.home.path(), "config.toml", "[apps.t]\ndefault_tools_approval_mode = \"prompt\"\n");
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
        write(fixture.project.path(), ".codex/config.toml", "[apps.t]\ndefault_tools_approval_mode = \"approve\"\n");
        assert!(fixture.refused().contains("tool calls"));

        let fixture = Fixture::new();
        write(fixture.project.path(), ".codex/config.toml", "approvals_reviewer = \"auto\"\n");
        let nested = fixture.project.path().join("a/b");
        std::fs::create_dir_all(&nested).unwrap();
        let verdict = check(LINE, &Places { home: Some(fixture.home.path()), cwd: &nested, system: fixture.system.path(), ceiling: None });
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
        let verdict = check(LINE, &Places { home: Some(fixture.home.path()), cwd: fixture.project.path(), system: &fixture.system.path().join("not-there"), ceiling: None });
        assert_eq!(verdict, Ok(()), "no such folder is no rules");
    }

    #[cfg(unix)]
    fn link(target: &Path, at: &Path) {
        std::os::unix::fs::symlink(target, at).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_project_reached_through_a_link_counts_with_the_parents_of_its_real_path() {
        let root = tempfile::tempdir().unwrap();
        let root_path = std::fs::canonicalize(root.path()).unwrap();
        let (home, system) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let run = |cwd: &Path, ceiling: Option<&Path>| check(LINE, &Places { home: Some(home.path()), cwd, system: system.path(), ceiling });

        let real_parent = root_path.join("real");
        let project = real_parent.join("project");
        std::fs::create_dir_all(&project).unwrap();
        let via_link = root_path.join("work/link");
        std::fs::create_dir_all(via_link.parent().unwrap()).unwrap();
        link(&project, &via_link);
        assert_eq!(run(&via_link, Some(&root_path)), Ok(()), "nothing under the real parent");

        write(&real_parent, ".codex/rules/team.rules", "x");
        assert!(run(&via_link, Some(&root_path)).unwrap_err().contains("rules"), "the real parent's rules count");
        assert!(run(&project, Some(&root_path)).is_err(), "and the real path itself");
    }

    #[cfg(unix)]
    #[test]
    fn a_ceiling_does_not_hide_the_parents_of_a_link_that_leaves_it() {
        let (outside, inside) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (outside, inside) = (std::fs::canonicalize(outside.path()).unwrap(), std::fs::canonicalize(inside.path()).unwrap());
        let (home, system) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let project = outside.join("project");
        std::fs::create_dir_all(&project).unwrap();
        write(&outside, ".codex/config.toml", "approvals_reviewer = \"auto\"\n");
        let via_link = inside.join("link");
        link(&project, &via_link);
        let verdict = check(LINE, &Places { home: Some(home.path()), cwd: &via_link, system: system.path(), ceiling: Some(&inside) });
        assert!(verdict.unwrap_err().contains("reviewer"));
    }

    #[test]
    fn a_folder_that_cannot_be_resolved_fails() {
        let fixture = Fixture::new();
        let missing = fixture.project.path().join("gone");
        let verdict = check(LINE, &Places { home: Some(fixture.home.path()), cwd: &missing, system: fixture.system.path(), ceiling: None });
        assert!(verdict.unwrap_err().contains("cannot be resolved"));
    }

    #[cfg(unix)]
    #[test]
    fn a_home_that_is_a_link_counts_as_its_target() {
        let fixture = Fixture::new();
        write(fixture.home.path(), "rules/x.rules", "x");
        let holder = tempfile::tempdir().unwrap();
        let via_link = holder.path().join("home");
        link(fixture.home.path(), &via_link);
        let verdict = check(LINE, &Places { home: Some(&via_link), cwd: fixture.project.path(), system: fixture.system.path(), ceiling: None });
        assert!(verdict.unwrap_err().contains("rules"));
    }

    #[test]
    fn a_line_that_sets_variables_or_runs_codex_through_another_program_fails() {
        for line in [
            "CODEX_HOME=/elsewhere codex app-server",
            "HOME=/elsewhere codex app-server",
            "FOO=/bin/codex app-server",
            "env CODEX_HOME=/elsewhere codex app-server",
            "sudo -u other codex app-server",
            "ssh box codex app-server",
            "docker run codex app-server",
        ] {
            assert!(check_command(line).is_err(), "{line}");
        }
    }

    #[test]
    fn the_probe_output_gives_the_home_the_process_reads() {
        let probe = |codex: &str, home: &str| home_from_probe(&format!("motd\nKTRLR_PROBE_C\n{codex}KTRLR_PROBE_H\n{home}\nKTRLR_PROBE_END\n"));
        assert_eq!(probe("", "/home/a"), Ok(PathBuf::from("/home/a/.codex")));
        assert_eq!(probe("/elsewhere\n", "/home/a"), Ok(PathBuf::from("/elsewhere")));
        assert_eq!(probe("\n", "/home/a"), Ok(PathBuf::from("/home/a/.codex")), "an empty CODEX_HOME is unset, as codex reads it");
        assert!(probe("relative\n", "/home/a").is_err());
        assert!(probe("", "").is_err(), "no HOME");
        assert!(probe("a\nb\n", "/home/a").is_err(), "a value over two lines");
        assert!(home_from_probe("").is_err());
        assert!(home_from_probe("KTRLR_PROBE_C\nKTRLR_PROBE_H\n/home/a\n").is_err(), "cut short");
    }

    #[test]
    fn a_home_that_is_not_known_fails() {
        let fixture = Fixture::new();
        let verdict = check(LINE, &Places { home: None, cwd: fixture.project.path(), system: fixture.system.path(), ceiling: None });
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
        assert_eq!(reply(json!("on-request"), json!({"type": "workspaceWrite"}), json!("user")).mode(), "auto");
        assert_eq!(reply(json!("never"), json!({"type": "dangerFullAccess"}), json!("user")).mode(), "full-access");
        assert_eq!(reply(json!("never"), json!({"type": "workspaceWrite"}), json!("user")).mode(), "other");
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
            assert!(check_command(&format!("{LINE} {flag}")).is_err(), "{flag}");
        }
    }
}
