use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use ktrlr_proto::{ErrorKind, RpcError};
use serde_json::{Value, json};
use sessions::Identity;
use sha2::{Digest, Sha256};
use workspaces::driver::wrapper::{Needs, Pass, Policy, Wrapper};

use crate::Inner;

const SRT: &str = "name: srt\nargv: [srt, --settings, '{wrapper_config}', --]\npass: string\npolicy: srt\n";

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
    prepare(inner, identity, cwd, line, false)
}

pub(crate) fn launch(inner: &Inner, identity: Option<&Identity>, cwd: &Path, line: &str) -> Result<String, RpcError> {
    Ok(prepare(inner, identity, cwd, line, true)?.line)
}

fn prepare(inner: &Inner, identity: Option<&Identity>, cwd: &Path, line: &str, write: bool) -> Result<Wrapped, RpcError> {
    let Some((identity, name)) = identity.and_then(|id| Some((id, id.wrapper.as_deref()?))) else {
        return Ok(Wrapped { line: line.to_owned(), files: Vec::new(), needs: None });
    };
    if cfg!(windows) {
        return Err(RpcError::new(ErrorKind::Unavailable, "agent wrappers are not supported on Windows"));
    }
    let wrapper = read(inner, name)?;
    let (env, argv) = split(line);
    let mut needs = needs(inner, identity, cwd, &wrapper);
    needs.env.extend(env.keys().cloned());
    if let Some(program) = argv.first() {
        if Path::new(program).is_absolute() {
            needs.read.insert(program.to_owned());
        } else if write {
            if let Some(path) = crate::machines::which_all(std::slice::from_ref(program)).map_err(invalid)?.pop().flatten() {
                needs.read.insert(path);
            }
        }
    }
    let config = match wrapper.policy {
        Some(Policy::Srt) => Some(policy_file(inner, &needs, write)?),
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
        read: BTreeSet::from([wiring.join(&identity.driver).display().to_string(), wiring.join("claude-session").display().to_string()]),
        write: BTreeSet::from([workdir]),
        sockets: BTreeSet::from([paths.socket.display().to_string()]),
        env: ["KTRLR_SESSION", "KTRLR_TOKEN", "KTRLR_AGENT", "KTRLR_SOCKET", "KTRLR_VIEW"].map(str::to_owned).into_iter().collect(),
        domains: wrapper.allowed_domains.iter().cloned().collect(),
    };
    if let Ok(path) = std::env::current_exe() {
        needs.read.insert(path.display().to_string());
    }
    let home = std::env::home_dir();
    let adapter = identity.adapter.as_deref().unwrap_or(&identity.driver);
    let state = match adapter {
        "claude" => {
            needs.domains.extend(["api.anthropic.com".into(), "claude.ai".into(), "platform.claude.com".into()]);
            if let Some(home) = &home {
                needs.read.insert(home.join(".claude.json").display().to_string());
            }
            inner.options.claude_config_dir.clone().or_else(|| home.as_ref().map(|home| home.join(".claude")))
        }
        "codex" => {
            needs.domains.extend(["chatgpt.com".into(), "api.openai.com".into(), "auth.openai.com".into()]);
            crate::conversation::codex_home(inner)
        }
        "pi" => inner.options.pi_sessions_dir.clone().and_then(|dir| dir.parent().map(Path::to_path_buf)).or_else(|| home.map(|home| home.join(".pi/agent"))),
        _ => None,
    };
    if let Some(state) = state {
        needs.write.insert(state.display().to_string());
    }
    needs
}

fn policy_file(inner: &Inner, needs: &Needs, write: bool) -> Result<String, RpcError> {
    let policy = srt_policy(needs, std::env::home_dir().as_deref());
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

fn srt_policy(needs: &Needs, home: Option<&Path>) -> Value {
    let deny = home.map(|path| path.display().to_string()).into_iter().collect::<Vec<_>>();
    let allow = needs.read.union(&needs.write).chain(&needs.sockets).collect::<BTreeSet<_>>();
    json!({
        "filesystem": {"denyRead": deny, "allowRead": allow, "allowWrite": needs.write, "denyWrite": []},
        "network": {"allowedDomains": needs.domains, "deniedDomains": [], "allowUnixSockets": needs.sockets},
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
            write: ["/home/work/checkout".into()].into(),
            sockets: ["/home/work/run/daemon.sock".into()].into(),
            env: ["KTRLR_SESSION".into(), "KTRLR_TOKEN".into()].into(),
            domains: ["example.com".into()].into(),
        };
        let policy = srt_policy(&needs, Some(Path::new("/home/work")));
        assert_eq!(policy["filesystem"]["denyRead"], json!(["/home/work"]));
        assert_eq!(policy["filesystem"]["allowWrite"], json!(["/home/work/checkout"]));
        assert_eq!(policy["network"]["allowUnixSockets"], json!(["/home/work/run/daemon.sock"]));
        assert_eq!(policy["network"]["allowedDomains"], json!(["example.com"]));
        assert!(!policy.to_string().contains("KTRLR_TOKEN"));
    }
}
