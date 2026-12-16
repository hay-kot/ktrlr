use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

use ktrlr_proto::{ErrorKind, RpcError};
use serde_json::{Value, json};
use sessions::Identity;
use sha2::{Digest, Sha256};
use workspaces::driver::wrapper::{Needs, Pass, Policy, Wrapper};

use crate::Inner;

const SRT: &str = "name: srt\nargv: [srt, --settings, '{wrapper_config}', -c]\npass: string\npolicy: srt\n";

const CLAUDE_DOMAINS: [&str; 3] = ["api.anthropic.com", "claude.ai", "platform.claude.com"];
const CODEX_DOMAINS: [&str; 3] = ["chatgpt.com", "api.openai.com", "auth.openai.com"];

/// claude keeps its temp files in `/tmp/claude-<uid>`, where unwrapped sessions keep scripts they run. srt gives a
/// sandboxed process `/tmp/claude`, so claude uses that one.
const CLAUDE_SRT_TEMP: &str = "CLAUDE_CODE_TMPDIR=/tmp/claude";

/// What each agent loads code or commands from in its state folder. An unwrapped agent reads the same folder, so a
/// wrapped one that could write these would run commands outside its sandbox at the next unwrapped start.
const CLAUDE_COMMANDS: &[&str] = &[
    "settings.json",
    "settings.local.json",
    ".claude.json",
    "CLAUDE.md",
    "hooks",
    "plugins",
    "commands",
    "agents",
    "skills",
    "workflows",
    "local",
    "shell-snapshots",
    "scheduled_tasks.json",
    "daemon",
    "jobs",
];
const CODEX_COMMANDS: &[&str] = &["config.toml", "hooks.json", "hooks", "rules", "AGENTS.md", "AGENTS.override.md", "agents", "prompts", "skills", "plugins", "packages"];
const PI_COMMANDS: &[&str] = &[
    "settings.json",
    "models.json",
    "mcp.json",
    "trust.json",
    "AGENTS.md",
    "SYSTEM.md",
    "APPEND_SYSTEM.md",
    "extensions",
    "agents",
    "prompts",
    "skills",
    "themes",
    "tools",
    "hooks",
    "bin",
    "npm",
    "git",
];

/// Whether the wrapped process owns a terminal (an agent terminal) or talks over pipes (the conversation view, history probes).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Io {
    Terminal,
    Pipes,
}

fn invalid(why: impl Into<String>) -> RpcError {
    RpcError::new(ErrorKind::Invalid, why.into())
}

fn read(inner: &Inner, name: &str) -> Result<Wrapper, RpcError> {
    if name.is_empty() || !name.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'-' | b'_')) {
        return Err(invalid(format!("invalid agent wrapper name {name:?}")));
    }
    let path = inner.options.paths.config_home.join("wrappers").join(format!("{name}.yaml"));
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && name == "srt" => SRT.to_owned(),
        Err(e) => return Err(invalid(format!("cannot read agent wrapper {}: {e}", path.display()))),
    };
    let wrapper = Wrapper::parse(&text).map_err(|e| invalid(e.to_string()))?;
    if wrapper.name != name {
        return Err(invalid(format!("agent wrapper {} declares name {:?}, expected {name:?}", path.display(), wrapper.name)));
    }
    Ok(wrapper)
}

pub(crate) fn choose(inner: &Inner, identity: &mut Option<Identity>, choice: Option<&str>) -> Result<(), RpcError> {
    let Some(choice) = choice else { return Ok(()) };
    if choice == "none" {
        if let Some(identity) = identity {
            identity.wrapper = None;
        }
        return Ok(());
    }
    let identity = identity.as_mut().ok_or_else(|| invalid("a wrapper needs a named agent driver or integration"))?;
    read(inner, choice)?;
    identity.wrapper = Some(choice.to_owned());
    Ok(())
}

pub(crate) struct Wrapped {
    pub line: String,
    pub files: Vec<String>,
    pub needs: Option<Needs>,
}

pub(crate) fn preview(inner: &Inner, identity: Option<&Identity>, cwd: &Path, line: &str) -> Result<Wrapped, RpcError> {
    prepare(inner, identity, cwd, line, Io::Terminal, false)
}

pub(crate) fn launch(inner: &Inner, identity: Option<&Identity>, cwd: &Path, line: &str, io: Io) -> Result<String, RpcError> {
    Ok(prepare(inner, identity, cwd, line, io, true)?.line)
}

fn prepare(inner: &Inner, identity: Option<&Identity>, cwd: &Path, line: &str, io: Io, write: bool) -> Result<Wrapped, RpcError> {
    let Some((identity, name)) = identity.and_then(|id| Some((id, id.wrapper.as_deref()?))) else {
        return Ok(Wrapped { line: line.to_owned(), files: Vec::new(), needs: None });
    };
    if cfg!(windows) {
        return Err(RpcError::new(ErrorKind::Unavailable, "agent wrappers are not supported on Windows"));
    }
    let wrapper = read(inner, name)?;
    let own_temp = wrapper.policy == Some(Policy::Srt) && adapter(identity) == "claude";
    let line = &if own_temp { format!("{CLAUDE_SRT_TEMP} {line}") } else { line.to_owned() };
    let (env, argv) = split(line);
    let mut needs = needs(inner, identity, cwd, &wrapper);
    needs.env.extend(env.keys().cloned());
    // An agent's shell finds `ktrl` on PATH, which may be a link in the denied home.
    let programs: Vec<String> = argv.first().cloned().into_iter().chain(["ktrl".to_owned()]).collect();
    for path in crate::machines::which_all(&programs).map_err(invalid)?.into_iter().flatten().filter(|path| Path::new(path).is_absolute()) {
        let reads = program_paths(Path::new(&path), &needs);
        needs.read.extend(reads);
    }
    let config = match wrapper.policy {
        Some(Policy::Srt) => Some(policy_file(inner, &needs, io, write)?),
        None => None,
    };
    let words = wrapper.wrap(line, &argv, &needs, config.as_deref()).map_err(|e| invalid(e.to_string()))?;
    let quote = crate::rules::shell_word;
    let assignments = env.into_iter().filter(|_| wrapper.pass == Pass::Argv).map(|(key, value)| format!("{key}={}", quote(&value)));
    let line = assignments.chain(words.iter().map(|word| quote(word))).collect::<Vec<_>>().join(" ");
    Ok(Wrapped { line, files: config.into_iter().collect(), needs: Some(needs) })
}

fn needs(inner: &Inner, identity: &Identity, cwd: &Path, wrapper: &Wrapper) -> Needs {
    let paths = &inner.options.paths;
    let workdir = cwd.to_string_lossy().into_owned();
    let wiring = crate::agent_wiring::dir(&paths.data_home);
    let mut needs = Needs {
        workdir: workdir.clone(),
        read: BTreeSet::from([wiring.join(&identity.driver).display().to_string(), wiring.join(format!("{}-session", adapter(identity))).display().to_string()]),
        write: BTreeSet::from([workdir]),
        deny_write: BTreeSet::new(),
        sockets: BTreeSet::from([paths.socket.display().to_string()]),
        env: ["KTRLR_SESSION", "KTRLR_TOKEN", "KTRLR_AGENT", "KTRLR_SOCKET", "KTRLR_VIEW"].map(str::to_owned).into_iter().collect(),
        domains: wrapper.allowed_domains.iter().cloned().collect(),
    };
    let home = std::env::home_dir();
    let expand = |path: &String| match (path.strip_prefix("~/"), &home) {
        (Some(rest), Some(home)) => home.join(rest).display().to_string(),
        _ => path.clone(),
    };
    needs.read.extend(wrapper.allow_read.iter().map(expand));
    needs.write.extend(wrapper.allow_write.iter().map(expand));
    if let Ok(path) = std::env::current_exe() {
        let reads = program_paths(&path, &needs);
        needs.read.extend(reads);
    }
    let (state, domains, commands) = match adapter(identity) {
        "claude" => {
            let dir = inner.options.claude_config_dir.clone();
            needs.read.extend(crate::agent_trust::config_file(dir.as_deref()).map(|file| file.display().to_string()));
            (dir.or_else(crate::conversation::claude::config_dir_from_env), CLAUDE_DOMAINS.to_vec(), CLAUDE_COMMANDS)
        }
        "codex" => (crate::conversation::codex_home(inner), CODEX_DOMAINS.to_vec(), CODEX_COMMANDS),
        "pi" => (crate::conversation::pi::agent_dir(inner), [CLAUDE_DOMAINS, CODEX_DOMAINS].concat(), PI_COMMANDS),
        _ => (None, Vec::new(), [].as_slice()),
    };
    needs.domains.extend(domains.into_iter().map(str::to_owned));
    if let Some(state) = state {
        needs.deny_write.extend(commands.iter().map(|name| state.join(name)).chain(scripts(&state)).map(|path| path.display().to_string()));
        needs.write.insert(state.display().to_string());
    }
    needs
}

fn adapter(identity: &Identity) -> &str {
    identity.adapter.as_deref().unwrap_or(&identity.driver)
}

/// The scripts at the top of an agent's state folder, where a status line or hook that its settings name often lives.
fn scripts(state: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(state) else { return Vec::new() };
    let script = |path: &PathBuf| path.extension().and_then(|e| e.to_str()).is_some_and(|e| matches!(e, "sh" | "bash" | "zsh" | "fish" | "py" | "js" | "mjs" | "cjs" | "ts" | "rb" | "pl"));
    entries.flatten().map(|entry| entry.path()).filter(script).collect()
}

/// What a sandbox must let the agent read to run `program`: each link on the way to it, the file at the end, and the
/// `node_modules` folder of a program installed in one. A link the sandboxed agent can write is not followed: it could
/// point the next start at any file.
fn program_paths(program: &Path, needs: &Needs) -> BTreeSet<String> {
    const MAX_LINKS: usize = 40;
    let writable = |path: &Path| needs.write.iter().any(|dir| path.starts_with(dir)) && !needs.deny_write.iter().any(|dir| path.starts_with(dir));
    let mut reads = BTreeSet::new();
    let mut path = program.to_path_buf();
    for _ in 0..MAX_LINKS {
        let link = path.ancestors().collect::<Vec<_>>().into_iter().rev().find_map(|prefix| Some((prefix.to_path_buf(), std::fs::read_link(prefix).ok()?)));
        let Some((link, target)) = link else { break };
        if writable(&link) {
            break;
        }
        reads.insert(link.display().to_string());
        let rest = path.strip_prefix(&link).expect("the link is a prefix of the path").to_path_buf();
        path = normal(&link.parent().unwrap_or(Path::new("/")).join(target).join(rest));
    }
    let modules = path.ancestors().filter(|dir| dir.file_name().is_some_and(|name| name == "node_modules")).last();
    reads.extend(modules.map(|dir| dir.display().to_string()));
    reads.insert(path.display().to_string());
    reads
}

/// `path` without `.` and `..`. Its folders must hold no links, or `..` would name another folder.
fn normal(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => drop(out.pop()),
            part => out.push(part),
        }
    }
    out
}

fn policy_file(inner: &Inner, needs: &Needs, io: Io, write: bool) -> Result<String, RpcError> {
    let policy = srt_policy(needs, std::env::home_dir().as_deref(), io);
    let bytes = serde_json::to_vec_pretty(&policy).expect("the policy is JSON");
    let key = format!("{:x}", Sha256::digest(&bytes));
    let path = inner.options.paths.run_dir.join("wrappers").join(format!("{key}.json"));
    if write && !path.is_file() {
        std::fs::create_dir_all(path.parent().expect("policy files have a parent"))
            .and_then(|()| crate::paths::write_atomic(&path, &bytes))
            .map_err(|e| RpcError::new(ErrorKind::Unavailable, format!("cannot write {}: {e}", path.display())))?;
    }
    Ok(path.display().to_string())
}

/// `allowPty` lets a terminal agent set raw mode; without it keys echo and Enter does not submit. srt then also opens the
/// person's other terminals, so a process on pipes does not get it.
fn srt_policy(needs: &Needs, home: Option<&Path>, io: Io) -> Value {
    let deny = home.map(|path| path.display().to_string()).into_iter().collect::<Vec<_>>();
    let allow = needs.read.union(&needs.write).chain(&needs.sockets).collect::<BTreeSet<_>>();
    json!({
        "filesystem": {"denyRead": deny, "allowRead": allow, "allowWrite": needs.write, "denyWrite": needs.deny_write},
        "network": {"allowedDomains": needs.domains, "deniedDomains": [], "allowUnixSockets": needs.sockets},
        "allowPty": io == Io::Terminal,
    })
}

pub(crate) fn split(line: &str) -> (BTreeMap<String, String>, Vec<String>) {
    let mut parts = workspaces::command::split_words(line).into_iter().peekable();
    let mut env = BTreeMap::new();
    while let Some((key, value)) = parts.peek().and_then(|word| word.split_once('=')).filter(|(key, _)| crate::rules::valid_env_name(key)) {
        env.insert(key.to_owned(), value.to_owned());
        parts.next();
    }
    (env, parts.collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn srt_policy_grants_the_named_socket_and_worktree_without_opening_home() {
        let needs = Needs {
            workdir: "/home/work/checkout".into(),
            read: ["/home/work/bin/ktrl".into()].into(),
            write: ["/home/work/checkout".into(), "/home/work/.claude".into()].into(),
            deny_write: ["/home/work/.claude/settings.json".into()].into(),
            sockets: ["/home/work/run/daemon.sock".into()].into(),
            env: ["KTRLR_SESSION".into(), "KTRLR_TOKEN".into()].into(),
            domains: ["example.com".into()].into(),
        };
        let policy = srt_policy(&needs, Some(Path::new("/home/work")), Io::Pipes);
        assert_eq!(policy["filesystem"]["denyRead"], json!(["/home/work"]));
        assert_eq!(policy["filesystem"]["allowWrite"], json!(["/home/work/.claude", "/home/work/checkout"]));
        assert_eq!(policy["filesystem"]["denyWrite"], json!(["/home/work/.claude/settings.json"]));
        assert_eq!((&policy["allowPty"], &srt_policy(&needs, None, Io::Terminal)["allowPty"]), (&json!(false), &json!(true)));
        assert_eq!(policy["network"]["allowUnixSockets"], json!(["/home/work/run/daemon.sock"]));
        assert_eq!(policy["network"]["allowedDomains"], json!(["example.com"]));
        assert!(!policy.to_string().contains("KTRLR_TOKEN"));
    }

    #[cfg(unix)]
    #[test]
    fn a_program_is_readable_through_its_links_but_not_through_one_the_agent_can_write() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let at = |path: &str| root.join(path).display().to_string();
        for folder in ["bin", "share/v1", "lib/node_modules/pi/dist", "state/packages", "secret"] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
        }
        for file in ["share/v1/claude", "lib/node_modules/pi/dist/cli.js", "secret/key"] {
            std::fs::write(root.join(file), "").unwrap();
        }
        symlink("v1", root.join("share/current")).unwrap();
        symlink("../share/current/claude", root.join("bin/claude")).unwrap();
        symlink("../lib/node_modules/pi/dist/cli.js", root.join("bin/pi")).unwrap();
        symlink(root.join("secret/key"), root.join("state/codex")).unwrap();
        symlink(root.join("state/codex"), root.join("bin/codex")).unwrap();
        let needs = Needs { write: [at("state")].into(), deny_write: [at("state/packages")].into(), ..Needs::default() };
        let paths = |program: &str| program_paths(&root.join(program), &needs);
        assert_eq!(paths("bin/claude"), [at("bin/claude"), at("share/current"), at("share/v1/claude")].into());
        assert_eq!(paths("bin/pi"), [at("bin/pi"), at("lib/node_modules"), at("lib/node_modules/pi/dist/cli.js")].into());
        assert_eq!(paths("bin/codex"), [at("bin/codex"), at("state/codex")].into());
    }
}
