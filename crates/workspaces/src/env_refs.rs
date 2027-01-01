//! `${NAME}` references and header commands in an MCP server definition, and how each agent's config file carries them.
//!
//! A plugin's server takes tokens and per-machine paths as references to the chat's env (`${GRAFANA_TOKEN}`,
//! `${KTRLR_WORKSPACE_PATH}`), never as values, because the generated files sit in a folder other machines may share. Claude expands them itself. Codex and pi do not, so a stdio server that uses one starts through `sh -c`, where the shell
//! expands them from the env the agent hands its servers; Codex also needs those names in `env_vars`, or it hands over only a
//! fixed few. In a remote server's headers pi expands them too. A reference that an agent's file cannot carry leaves the server out of that file, with a problem.
//!
//! Claude and codex each have a key for `headers_helper` and get the command as it is. Pi runs one command per header, so its
//! file names `ktrl mcp-header`, which runs the helper and prints `Authorization`.

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;

use crate::catalog::{Server, Transport};
use crate::driver::EnvRefs;

/// Who reads a generated MCP file: a driver's name, and what its file can do with a reference.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Agent<'a> {
    pub name: &'a str,
    pub refs: EnvRefs,
    /// This machine's `ktrl`, which pi's file names for a `headers_helper`.
    pub ktrl: Option<&'a Path>,
}

static REFERENCE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\$\{([A-Za-z_][A-Za-z0-9_]*)\}").expect("the reference pattern compiles"));

/// The variables `text` refers to, in order of first use.
pub fn references(text: &str) -> Vec<String> {
    let mut seen = BTreeSet::new();
    REFERENCE.captures_iter(text).map(|captures| captures[1].to_owned()).filter(|name| seen.insert(name.clone())).collect()
}

fn whole_reference(text: &str) -> Option<&str> {
    let inner = text.strip_prefix("${")?.strip_suffix('}')?;
    (references(text).len() == 1 && format!("${{{inner}}}") == text).then_some(inner)
}

/// `server` as `agent`'s config can hold it, or why it cannot.
pub(crate) fn express(agent: Agent, server: &Server) -> Result<Server, String> {
    if agent.refs == EnvRefs::Native {
        return Ok(server.clone());
    }
    match server.transport {
        Transport::Stdio => express_stdio(agent, server),
        Transport::Http | Transport::Sse => express_remote(agent, server),
    }
}

fn express_stdio(agent: Agent, server: &Server) -> Result<Server, String> {
    let referring_env: Vec<(&String, &String)> = server.env.iter().filter(|(_, value)| !references(value).is_empty()).collect();
    let words = std::iter::once(&server.command).chain(&server.args);
    let mut names: Vec<String> = words.clone().chain(referring_env.iter().map(|(_, value)| *value)).flat_map(|text| references(text)).collect();
    if names.is_empty() {
        return Ok(server.clone());
    }
    // There is no POSIX shell to expand them on Windows.
    if cfg!(windows) {
        return Err(format!("{} on Windows cannot expand ${{{}}}", agent.name, names[0]));
    }
    names.sort();
    names.dedup();
    let mut script = String::from("exec ");
    if !referring_env.is_empty() {
        script.push_str("env ");
        for (key, value) in &referring_env {
            script.push_str(&format!("{key}={} ", shell_word(value)));
        }
    }
    script.push_str(&words.map(|word| shell_word(word)).collect::<Vec<_>>().join(" "));
    Ok(Server {
        transport: Transport::Stdio,
        command: "sh".into(),
        args: vec!["-c".into(), script],
        env: server.env.iter().filter(|(_, value)| references(value).is_empty()).map(|(k, v)| (k.clone(), v.clone())).collect(),
        env_vars: if agent.refs == EnvRefs::Codex { names } else { Vec::new() },
        ..Server::default()
    })
}

fn express_remote(agent: Agent, server: &Server) -> Result<Server, String> {
    if let Some(name) = references(&server.url).first() {
        return Err(format!("{} cannot expand ${{{name}}} in a server's url", agent.name));
    }
    let mut out = Server { headers: Default::default(), ..server.clone() };
    for (header, value) in &server.headers {
        let name = references(value).into_iter().next().filter(|_| agent.refs != EnvRefs::Pi);
        let Some(name) = name else {
            out.headers.insert(header.clone(), value.clone());
            continue;
        };
        if agent.refs == EnvRefs::Codex {
            if let Some(whole) = whole_reference(value) {
                out.env_http_headers.insert(header.clone(), whole.to_owned());
                continue;
            }
            if let Some(token) = value.strip_prefix("Bearer ").and_then(whole_reference)
                && header.eq_ignore_ascii_case("authorization")
            {
                out.bearer_token_env_var = token.to_owned();
                continue;
            }
            return Err(format!("codex takes a header from the env only as the whole value or \"Bearer ${{NAME}}\", not {header}: {value}"));
        }
        return Err(format!("{} cannot expand ${{{name}}} in a header", agent.name));
    }
    if !server.headers_helper.is_empty() {
        match agent.refs {
            EnvRefs::Native | EnvRefs::Codex => {}
            EnvRefs::Pi => {
                out.headers.insert("Authorization".into(), pi_header_command(agent, &server.headers_helper)?);
                out.headers_helper.clear();
            }
            EnvRefs::Shell => return Err(format!("{} cannot run a headers_helper", agent.name)),
        }
    }
    Ok(out)
}

fn pi_header_command(agent: Agent, helper: &str) -> Result<String, String> {
    // The command is quoted for a POSIX shell.
    if cfg!(windows) {
        return Err(format!("{} on Windows cannot run a headers_helper", agent.name));
    }
    let ktrl = agent.ktrl.ok_or_else(|| format!("{} runs a headers_helper through ktrl, and ktrl's path is not known", agent.name))?;
    Ok(format!("!{} mcp-header Authorization {}", quoted(&ktrl.to_string_lossy()), quoted(helper)))
}

/// `text` as one shell word that the shell expands nothing in.
fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// `text` as one shell word: literal parts single-quoted, references left for the shell to expand.
fn shell_word(text: &str) -> String {
    if text.is_empty() {
        return "''".into();
    }
    let mut out = String::new();
    let mut rest = 0;
    let literal = |out: &mut String, part: &str| {
        if !part.is_empty() {
            out.push_str(&quoted(part));
        }
    };
    for found in REFERENCE.find_iter(text) {
        literal(&mut out, &text[rest..found.start()]);
        out.push('"');
        out.push_str(found.as_str());
        out.push('"');
        rest = found.end();
    }
    literal(&mut out, &text[rest..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLAUDE: Agent = Agent { name: "claude", refs: EnvRefs::Native, ktrl: None };
    const CODEX: Agent = Agent { name: "codex", refs: EnvRefs::Codex, ktrl: None };
    const PI: Agent = Agent { name: "pi", refs: EnvRefs::Pi, ktrl: None };
    const OTHER: Agent = Agent { name: "other", refs: EnvRefs::Shell, ktrl: None };

    fn stdio(command: &str, args: &[&str], env: &[(&str, &str)]) -> Server {
        Server { env: env.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect(), ..Server::stdio(command, args) }
    }

    #[test]
    fn references_are_braced_names_in_order() {
        assert_eq!(references("a ${B} $C ${D}x${B} ${1x} ${}"), ["B", "D"]);
    }

    #[test]
    fn claude_and_servers_without_references_are_written_as_they_are() {
        let server = stdio("uvx", &["tool", "${KTRLR_WORKSPACE_PATH}"], &[("T", "${KTRLR_INPUT_T}")]);
        assert_eq!(express(CLAUDE, &server).unwrap(), server);
        let plain = stdio("npx", &["-y", "x"], &[("A", "1")]);
        assert_eq!(express(CODEX, &plain).unwrap(), plain);
        assert_eq!(express(PI, &plain).unwrap(), plain);
    }

    #[cfg(unix)]
    #[test]
    fn a_stdio_server_with_references_starts_through_sh_for_codex_and_pi() {
        let server = stdio("uvx", &["solidcraft@0.53.0", "--allow-path", "${KTRLR_WORKSPACE_PATH}/models", "it's"], &[("TOKEN", "${KTRLR_INPUT_TOKEN}"), ("MODE", "fast")]);
        let codex = express(CODEX, &server).unwrap();
        assert_eq!(codex.command, "sh");
        assert_eq!(codex.args, ["-c", r#"exec env TOKEN="${KTRLR_INPUT_TOKEN}" 'uvx' 'solidcraft@0.53.0' '--allow-path' "${KTRLR_WORKSPACE_PATH}"'/models' 'it'\''s'"#]);
        assert_eq!(codex.env_vars, ["KTRLR_INPUT_TOKEN", "KTRLR_WORKSPACE_PATH"]);
        assert_eq!(codex.env.len(), 1, "a plain value stays in env");
        let pi = express(PI, &server).unwrap();
        assert_eq!(pi.args, codex.args);
        assert!(pi.env_vars.is_empty(), "env_vars is a codex key");
    }

    #[cfg(unix)]
    #[test]
    fn the_sh_script_expands_to_the_original_words() {
        let server = stdio("printf", &["%s|", "a b", "${X}/c", "q'uote", ""], &[]);
        let out = express(PI, &server).unwrap();
        let ran = std::process::Command::new(&out.command).args(&out.args).env("X", "/v w").output().unwrap();
        assert_eq!(String::from_utf8(ran.stdout).unwrap(), "a b|/v w/c|q'uote||");
    }

    #[test]
    fn remote_references_go_to_codex_env_headers_and_stay_as_they_are_for_pi() {
        let mut server = Server { transport: Transport::Http, url: "https://x/mcp".into(), ..Server::default() };
        server.headers.insert("Authorization".into(), "Bearer ${KTRLR_INPUT_TOKEN}".into());
        server.headers.insert("X-Org".into(), "${KTRLR_INPUT_ORG}".into());
        server.headers.insert("X-Plain".into(), "v".into());
        let codex = express(CODEX, &server).unwrap();
        assert_eq!(codex.bearer_token_env_var, "KTRLR_INPUT_TOKEN");
        assert_eq!(codex.env_http_headers["X-Org"], "KTRLR_INPUT_ORG");
        assert_eq!(codex.headers.keys().collect::<Vec<_>>(), ["X-Plain"]);
        assert_eq!(express(PI, &server).unwrap(), server);
        assert!(express(OTHER, &server).unwrap_err().contains("other cannot expand ${KTRLR_INPUT_"));

        server.headers.insert("X-Mixed".into(), "id=${KTRLR_INPUT_ORG}".into());
        assert!(express(CODEX, &server).unwrap_err().contains("X-Mixed"));
        let url = Server { transport: Transport::Sse, url: "https://${HOST}/mcp".into(), ..Server::default() };
        assert!(express(CODEX, &url).unwrap_err().contains("url"));
        assert!(express(PI, &url).unwrap_err().contains("url"));
    }

    const HELPER: &str = r#"t=$(read-token 'my vault') && printf '{"Authorization":"Bearer %s"}' "${t}""#;

    fn helped() -> Server {
        let mut server = Server { transport: Transport::Http, url: "https://x/mcp".into(), headers_helper: HELPER.into(), ..Server::default() };
        server.headers.insert("X-Org".into(), "acme".into());
        server
    }

    #[test]
    fn claude_and_codex_get_the_helper_as_it_is() {
        assert_eq!(express(CLAUDE, &helped()).unwrap(), helped());
        assert_eq!(express(CODEX, &helped()).unwrap(), helped());
        assert!(express(OTHER, &helped()).unwrap_err().contains("other cannot run a headers_helper"));
    }

    #[cfg(unix)]
    #[test]
    fn pi_gets_a_command_for_authorization_that_hands_ktrl_the_helper_whole() {
        assert!(express(PI, &helped()).unwrap_err().contains("ktrl's path is not known"));
        let dir = tempfile::tempdir().unwrap();
        // Stands in for ktrl: it prints its arguments, one per line.
        let ktrl = dir.path().join("it's ktrl");
        std::fs::write(&ktrl, "#!/bin/sh\nprintf '%s\\n' \"$@\"\n").unwrap();
        let out = express(Agent { ktrl: Some(&ktrl), ..PI }, &helped()).unwrap();
        assert!(out.headers_helper.is_empty(), "pi has no key for it");
        assert_eq!(out.headers["X-Org"], "acme");
        let command = out.headers["Authorization"].strip_prefix('!').unwrap();
        let ran = std::process::Command::new("sh").arg("-c").arg(command.replacen('\'', "sh '", 1)).output().unwrap();
        assert_eq!(String::from_utf8(ran.stdout).unwrap(), format!("mcp-header\nAuthorization\n{HELPER}\n"));
    }
}
