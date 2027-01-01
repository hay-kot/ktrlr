//! The MCP config files the generator writes: `.mcp.json`, `.codex/config.toml`
//! and `.pi/mcp.json`.

use std::collections::BTreeMap;

use serde::Serialize;

use crate::catalog::{Server, Transport};
use crate::driver::{self, Driver, EnvRefs, McpFormat};
use crate::error::Error;
use crate::gocompat::go_json_escape;

type Render = fn(&BTreeMap<String, Server>) -> Result<Vec<u8>, Error>;

/// One generated MCP config file. The generator writes every wiring into
/// every workspace, whichever agent the command starts, so a command that
/// names the file of an agent this build has never heard of still receives
/// the workspace's declared servers.
pub(crate) struct Wiring<'a> {
    /// The driver the file is for.
    pub agent: &'a str,
    pub env_refs: EnvRefs,
    /// Relative to the workspace directory.
    pub file: &'a str,
    pub render: Render,
    /// Whether the generator owns the file's whole parent directory and
    /// removes anything else in it. `.pi/` also holds the user's own pi
    /// settings and extensions, so only the file is written there.
    pub owns_dir: bool,
}

/// The MCP file of every driver that has one, in the order they are written:
/// sorted by driver name (claude, codex, pi).
pub(crate) fn wirings<'a>(drivers: impl IntoIterator<Item = &'a Driver>) -> Vec<Wiring<'a>> {
    drivers
        .into_iter()
        .filter_map(|driver| {
            let render: Render = match driver.mcp.format {
                McpFormat::ClaudeJson => render_mcp_json,
                McpFormat::CodexToml => render_codex_toml,
                McpFormat::None => return None,
            };
            // Only a shipped layout can reconcile its whole directory. A user driver can name an authored directory.
            let owns_dir = driver.mcp.owns_dir && driver::built_in(&driver.name).is_some_and(|original| original.mcp.file == driver.mcp.file && original.mcp.owns_dir);
            // A person's copy of a shipped driver may name no env_refs. Two drivers of one file must write the same bytes, or the
            // workspace does not open, so the copy gets those of the shipped one.
            let shipped = driver::built_ins().iter().find(|shipped| shipped.mcp.file == driver.mcp.file && shipped.mcp.format == driver.mcp.format);
            let env_refs = match (driver.mcp.env_refs, shipped) {
                (EnvRefs::Shell, Some(shipped)) => shipped.mcp.env_refs,
                (own, _) => own,
            };
            Some(Wiring { agent: &driver.name, env_refs, file: &driver.mcp.file, render, owns_dir })
        })
        .collect()
}

/// Where the generator installs a workspace's skills: each driver's skills
/// folder, once, in driver order.
pub(crate) fn skill_dirs<'a>(drivers: impl IntoIterator<Item = &'a Driver>) -> Vec<&'a str> {
    let mut dirs: Vec<&str> = Vec::new();
    for dir in drivers.into_iter().map(|driver| driver.skills.dir.as_str()).filter(|dir| !dir.is_empty()) {
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    dirs
}

fn is_empty_str(value: &&str) -> bool {
    value.is_empty()
}

/// One entry under `.mcp.json`'s `mcpServers`, claude's own format. A remote
/// server carries `type` plus url and headers; a stdio server carries
/// command, args and env and no `type` (claude infers stdio from its
/// absence). Field order is the order of the output.
#[derive(Serialize)]
struct McpJsonServer<'a> {
    #[serde(rename = "type", skip_serializing_if = "is_empty_str")]
    kind: &'a str,
    #[serde(skip_serializing_if = "is_empty_str")]
    command: &'a str,
    #[serde(skip_serializing_if = "<[String]>::is_empty")]
    args: &'a [String],
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    env: &'a BTreeMap<String, String>,
    #[serde(skip_serializing_if = "is_empty_str")]
    url: &'a str,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    headers: &'a BTreeMap<String, String>,
    #[serde(rename = "headersHelper", skip_serializing_if = "is_empty_str")]
    headers_helper: &'a str,
}

#[derive(Serialize)]
struct McpJson<'a> {
    #[serde(rename = "mcpServers")]
    mcp_servers: BTreeMap<&'a str, McpJsonServer<'a>>,
}

/// Encodes `servers` as claude's `.mcp.json`: two-space indent, a trailing
/// newline, and Go's HTML escaping on top. The `BTreeMap`s give the server id
/// order and the env and header order; nothing here goes through a
/// `serde_json::Value`, whose key order depends on the `preserve_order`
/// feature.
pub(crate) fn render_mcp_json(servers: &BTreeMap<String, Server>) -> Result<Vec<u8>, Error> {
    static NO_VALUES: BTreeMap<String, String> = BTreeMap::new();
    let mut out = McpJson { mcp_servers: BTreeMap::new() };
    for (id, server) in servers {
        let remote = matches!(server.transport, Transport::Http | Transport::Sse);
        let entry = if remote {
            McpJsonServer { kind: server.transport.as_str(), command: "", args: &[], env: &NO_VALUES, url: &server.url, headers: &server.headers, headers_helper: &server.headers_helper }
        } else {
            McpJsonServer { kind: "", command: &server.command, args: &server.args, env: &server.env, url: &server.url, headers: &server.headers, headers_helper: "" }
        };
        out.mcp_servers.insert(id, entry);
    }
    let json = serde_json::to_string_pretty(&out).map_err(|e| Error::invalid(format!("encode .mcp.json: {e}")))?;
    let mut data = go_json_escape(&json).into_bytes();
    data.push(b'\n');
    Ok(data)
}

/// Hand-rolls codex's `.codex/config.toml`: one `[mcp_servers.<id>]` table
/// per server, sorted by id, with basic-string escaping for backslashes,
/// quotes and control characters. A full TOML encoder for a subset this small
/// would trade explicit key ordering here for a serializer's own habits.
pub(crate) fn render_codex_toml(servers: &BTreeMap<String, Server>) -> Result<Vec<u8>, Error> {
    let mut out = String::new();
    for (i, (id, server)) in servers.iter().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        out.push_str(&format!("[mcp_servers.{}]\n", toml_key(id)));
        if !server.command.is_empty() {
            out.push_str(&format!("command = {}\n", toml_string(&server.command)));
        }
        if !server.args.is_empty() {
            out.push_str(&format!("args = {}\n", toml_string_array(&server.args)));
        }
        if !server.env.is_empty() {
            out.push_str(&format!("env = {}\n", toml_string_map(&server.env)));
        }
        if !server.env_vars.is_empty() {
            out.push_str(&format!("env_vars = {}\n", toml_string_array(&server.env_vars)));
        }
        if !server.url.is_empty() {
            out.push_str(&format!("url = {}\n", toml_string(&server.url)));
        }
        if !server.headers.is_empty() {
            out.push_str(&format!("http_headers = {}\n", toml_string_map(&server.headers)));
        }
        if !server.headers_helper.is_empty() {
            out.push_str(&format!("http_headers_helper = {}\n", toml_string(&server.headers_helper)));
        }
        if !server.env_http_headers.is_empty() {
            out.push_str(&format!("env_http_headers = {}\n", toml_string_map(&server.env_http_headers)));
        }
        if !server.bearer_token_env_var.is_empty() {
            out.push_str(&format!("bearer_token_env_var = {}\n", toml_string(&server.bearer_token_env_var)));
        }
    }
    Ok(out.into_bytes())
}

/// Renders a TOML key, quoted as a basic string unless every character is
/// bare-key safe (`[A-Za-z0-9_-]`). A server id or env var name with any
/// other character would otherwise produce invalid TOML or silently change
/// the key's meaning: a bare `a.b` is two nested tables, not one key named
/// `a.b`.
fn toml_key(key: &str) -> String {
    let bare = !key.is_empty() && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    if bare { key.to_owned() } else { toml_string(key) }
}

/// Renders `s` as a TOML basic string. This is the writer's one
/// correctness-sensitive piece: backslash, quote and control characters are
/// escaped, and 0x7f and the other controls become `\uXXXX` with uppercase
/// hex.
fn toml_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            c if c < '\x20' || c == '\x7f' => out.push_str(&format!("\\u{:04X}", u32::from(c))),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Argument order is semantic, so it is preserved and never sorted.
fn toml_string_array(values: &[String]) -> String {
    let parts: Vec<String> = values.iter().map(|v| toml_string(v)).collect();
    format!("[{}]", parts.join(", "))
}

/// An inline table with key-sorted entries: env and headers have no order of
/// their own.
fn toml_string_map(map: &BTreeMap<String, String>) -> String {
    let parts: Vec<String> = map.iter().map(|(k, v)| format!("{} = {}", toml_key(k), toml_string(v))).collect();
    format!("{{ {} }}", parts.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn servers(entries: &[(&str, Server)]) -> BTreeMap<String, Server> {
        entries.iter().map(|(id, server)| ((*id).to_owned(), server.clone())).collect()
    }

    fn remote(url: &str, headers: &[(&str, &str)]) -> Server {
        Server {
            transport: Transport::Http,
            command: String::new(),
            args: Vec::new(),
            env: BTreeMap::new(),
            url: url.to_owned(),
            headers: headers.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect(),
            ..Server::default()
        }
    }

    fn text(data: Vec<u8>) -> String {
        String::from_utf8(data).unwrap()
    }

    #[test]
    fn the_drivers_give_the_files_and_folders_the_generator_writes() {
        let files: Vec<(&str, &str, bool)> = wirings(driver::built_ins()).iter().map(|w| (w.agent, w.file, w.owns_dir)).collect();
        assert_eq!(files, [("claude", ".mcp.json", false), ("codex", ".codex/config.toml", true), ("pi", ".pi/mcp.json", false)]);
        assert_eq!(skill_dirs(driver::built_ins()), [".claude/skills", ".agents/skills"]);
    }

    #[test]
    fn a_persons_copy_of_a_shipped_driver_writes_what_the_shipped_one_writes() {
        let copy = Driver::parse("version: 1\nname: mypi\ncommand: pi\nmcp: { format: claude-json, file: .pi/mcp.json }\n").unwrap();
        let other = Driver::parse("version: 1\nname: other\ncommand: other\nmcp: { format: claude-json, file: .other/mcp.json }\n").unwrap();
        let refs: Vec<EnvRefs> = wirings([&copy, &other]).iter().map(|w| w.env_refs).collect();
        assert_eq!(refs, [EnvRefs::Pi, EnvRefs::Shell]);
    }

    #[test]
    fn codex_toml_escapes_reserved_strings() {
        let mut server = Server::stdio("npx \"pkg\" \\bin", &["line1\nline2"]);
        server.env.insert("TOKEN".into(), "a\\b\"c".into());
        let got = text(render_codex_toml(&servers(&[("demo", server)])).unwrap());
        let want = "[mcp_servers.demo]\ncommand = \"npx \\\"pkg\\\" \\\\bin\"\nargs = [\"line1\\nline2\"]\nenv = { TOKEN = \"a\\\\b\\\"c\" }\n";
        assert_eq!(got, want);
    }

    #[test]
    fn toml_string_escapes_controls_with_uppercase_hex() {
        assert_eq!(toml_string("\x7f"), "\"\\u007F\"");
        assert_eq!(toml_string("\x01\x1f"), "\"\\u0001\\u001F\"");
        assert_eq!(toml_string("\x08\x0c\t\n\r"), "\"\\b\\f\\t\\n\\r\"");
        assert_eq!(toml_string("\u{e9}\u{2028}"), "\"\u{e9}\u{2028}\"");
    }

    #[test]
    fn toml_key_is_bare_only_when_every_character_is_safe() {
        assert_eq!(toml_key("a-b_C9"), "a-b_C9");
        assert_eq!(toml_key("a.b"), "\"a.b\"");
        assert_eq!(toml_key("has space"), "\"has space\"");
        assert_eq!(toml_key(""), "\"\"");
        assert_eq!(toml_key("\u{e9}"), "\"\u{e9}\"");
    }

    #[test]
    fn codex_toml_sorts_servers_by_id() {
        let got = text(render_codex_toml(&servers(&[("zulu", Server::stdio("true", &[])), ("alpha", Server::stdio("true", &[]))])).unwrap());
        assert_eq!(got, "[mcp_servers.alpha]\ncommand = \"true\"\n\n[mcp_servers.zulu]\ncommand = \"true\"\n");
    }

    #[test]
    fn codex_toml_quotes_a_reserved_table_key() {
        let got = text(render_codex_toml(&servers(&[("has space", Server::stdio("true", &[]))])).unwrap());
        assert_eq!(got, "[mcp_servers.\"has space\"]\ncommand = \"true\"\n");
    }

    #[test]
    fn codex_toml_renders_remote_servers_with_sorted_headers() {
        let got = text(render_codex_toml(&servers(&[("r", remote("https://example.com/mcp", &[("b", "2"), ("a", "1"), ("x.y", "3")]))])).unwrap());
        assert_eq!(got, "[mcp_servers.r]\nurl = \"https://example.com/mcp\"\nhttp_headers = { a = \"1\", b = \"2\", \"x.y\" = \"3\" }\n");
    }

    #[test]
    fn codex_toml_with_no_servers_is_empty() {
        assert_eq!(render_codex_toml(&BTreeMap::new()).unwrap(), b"");
    }

    #[test]
    fn mcp_json_is_key_sorted_and_types_remote_servers() {
        let got = text(
            render_mcp_json(&servers(&[
                ("zulu-remote", remote("https://example.com/mcp", &[("Authorization", "Bearer xyz")])),
                ("alpha-local", Server::stdio("npx", &["-y", "@playwright/mcp@latest"])),
            ]))
            .unwrap(),
        );
        let want = r#"{
  "mcpServers": {
    "alpha-local": {
      "command": "npx",
      "args": [
        "-y",
        "@playwright/mcp@latest"
      ]
    },
    "zulu-remote": {
      "type": "http",
      "url": "https://example.com/mcp",
      "headers": {
        "Authorization": "Bearer xyz"
      }
    }
  }
}
"#;
        assert_eq!(got, want);
    }

    #[test]
    fn mcp_json_with_no_servers_is_an_empty_object() {
        assert_eq!(text(render_mcp_json(&BTreeMap::new()).unwrap()), "{\n  \"mcpServers\": {}\n}\n");
    }

    #[test]
    fn mcp_json_uses_go_field_order_and_omits_empty_fields() {
        let mut server = Server::stdio("run", &["a"]);
        server.env.insert("K".into(), "V".into());
        server.url = "u".into();
        server.headers.insert("H".into(), "1".into());
        let got = text(render_mcp_json(&servers(&[("s", server)])).unwrap());
        let positions: Vec<usize> = ["\"command\"", "\"args\"", "\"env\"", "\"url\"", "\"headers\""].iter().map(|key| got.find(key).unwrap()).collect();
        assert!(positions.windows(2).all(|w| w[0] < w[1]), "{got}");
        assert!(!got.contains("\"type\""));
    }

    #[test]
    fn mcp_json_drops_command_args_and_env_from_a_remote_entry() {
        let mut server = remote("https://x", &[]);
        server.command = "ignored".into();
        server.args = vec!["ignored".into()];
        server.env.insert("A".into(), "b".into());
        server.transport = Transport::Sse;
        let got = text(render_mcp_json(&servers(&[("s", server)])).unwrap());
        assert_eq!(got, "{\n  \"mcpServers\": {\n    \"s\": {\n      \"type\": \"sse\",\n      \"url\": \"https://x\"\n    }\n  }\n}\n");
    }

    #[test]
    fn mcp_json_applies_go_escaping_to_values() {
        let mut server = Server::stdio("run", &["a<b>&c\u{2028}d\u{2029}", "\x08\x0c\x1f\x7f"]);
        server.env.insert("K".into(), "x\ty".into());
        let got = text(render_mcp_json(&servers(&[("s", server)])).unwrap());
        assert!(got.contains("\"a\\u003cb\\u003e\\u0026c\\u2028d\\u2029\""), "{got}");
        assert!(got.contains("\"\\b\\f\\u001f\x7f\""), "{got}");
        assert!(got.contains("\"K\": \"x\\ty\""), "{got}");
        assert!(got.ends_with("}\n"));
    }

    #[test]
    fn stdio_server_with_arguments_renders_in_both_formats() {
        let server = Server::stdio("/opt/bin/tool", &["--data-dir", "/data", "mcp", "serve", "--toolset", "drive,layout"]);
        let all = servers(&[("tool", server)]);
        let json: serde_json::Value = serde_json::from_slice(&render_mcp_json(&all).unwrap()).unwrap();
        assert_eq!(
            json,
            serde_json::json!({"mcpServers": {"tool": {
                "command": "/opt/bin/tool",
                "args": ["--data-dir", "/data", "mcp", "serve", "--toolset", "drive,layout"]
            }}})
        );
        assert_eq!(
            text(render_codex_toml(&all).unwrap()),
            "[mcp_servers.tool]\ncommand = \"/opt/bin/tool\"\nargs = [\"--data-dir\", \"/data\", \"mcp\", \"serve\", \"--toolset\", \"drive,layout\"]\n"
        );
    }
}
