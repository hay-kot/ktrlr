//! `mcps.yaml`: the user's own MCP server library.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use schemars::JsonSchema;
use serde::Deserialize;

use crate::catalog::Transport;
use crate::error::Error;
use crate::gocompat::go_quote;
use crate::yamlx::{decode, null_default};

const LIBRARY_VERSION: u32 = 1;

/// The user's own MCP server library, the escape hatch beyond the shipped
/// catalogue. Its field set is what `.mcp.json` can express, because that is
/// the format the generator emits: a library that could not describe a
/// remote server would make the escape hatch narrower than the shipped
/// catalogue.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct McpLibrary {
    #[serde(default)]
    pub version: u32,
    #[serde(default, deserialize_with = "null_default")]
    pub servers: BTreeMap<String, McpServer>,
}

/// One user-declared server. `type` defaults to `stdio` when empty.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(description = "One MCP server. A stdio server needs command and takes no url, headers or headers_helper. An http or sse server needs url and takes no command, args or env.")]
pub struct McpServer {
    /// The name to show.
    #[serde(default, deserialize_with = "null_default")]
    #[schemars(with = "Option<String>")]
    pub title: String,
    /// How a client reaches the server. Default stdio.
    #[serde(default, rename = "type", deserialize_with = "null_default")]
    #[schemars(with = "Option<String>", extend("enum" = ["stdio", "http", "sse", null]))]
    pub r#type: String,
    /// The program a stdio server runs. Required for stdio.
    #[serde(default, deserialize_with = "null_default")]
    #[schemars(with = "Option<String>")]
    pub command: String,
    /// Arguments for command. Stdio only.
    #[serde(default, deserialize_with = "null_default")]
    #[schemars(with = "Option<Vec<String>>")]
    pub args: Vec<String>,
    /// Environment variables for command. Stdio only. A value may refer to a plugin input as ${KTRLR_INPUT_<KEY>}.
    #[serde(default, deserialize_with = "null_default")]
    #[schemars(with = "Option<BTreeMap<String, String>>")]
    pub env: BTreeMap<String, String>,
    /// The address of an http or sse server. Required for those types.
    #[serde(default, deserialize_with = "null_default")]
    #[schemars(with = "Option<String>")]
    pub url: String,
    /// Request headers. http and sse only.
    #[serde(default, deserialize_with = "null_default")]
    #[schemars(with = "Option<BTreeMap<String, String>>")]
    pub headers: BTreeMap<String, String>,
    /// A shell command that prints a JSON object of request headers, for a secret that is read at each connection and never written to a file. http and sse only. Authorization cannot also be in headers. pi takes only Authorization from it.
    #[serde(default, deserialize_with = "null_default")]
    #[schemars(with = "Option<String>")]
    pub headers_helper: String,
}

impl McpLibrary {
    /// Checks every server's id and fields.
    pub fn validate(&self) -> Result<(), Error> {
        for (id, server) in &self.servers {
            if id.is_empty() {
                return Err(Error::invalid("mcps.yaml: server id must not be empty"));
            }
            server.validate().map_err(|message| Error::invalid(format!("mcps.yaml: server {}: {message}", go_quote(id))))?;
        }
        Ok(())
    }
}

impl McpServer {
    /// Checks the field set against what the server's transport can express:
    /// stdio requires `command` and rejects `url`, `headers` and
    /// `headers_helper`, http and sse require `url` and reject `command`,
    /// `args` and `env`.
    pub fn validate(&self) -> Result<(), String> {
        let transport = if self.r#type.is_empty() { Transport::Stdio } else { Transport::parse(&self.r#type).ok_or_else(|| format!("invalid type {}", go_quote(&self.r#type)))? };
        match transport {
            Transport::Stdio => {
                if self.command.is_empty() {
                    return Err("stdio requires command".into());
                }
                if !self.url.is_empty() || !self.headers.is_empty() {
                    return Err("stdio does not accept url or headers".into());
                }
                if !self.headers_helper.is_empty() {
                    return Err("stdio does not accept headers_helper".into());
                }
            }
            Transport::Http | Transport::Sse => {
                if self.url.is_empty() {
                    return Err(format!("{transport} requires url"));
                }
                if !self.command.is_empty() || !self.args.is_empty() || !self.env.is_empty() {
                    return Err(format!("{transport} does not accept command, args or env"));
                }
                // With both, codex sends the static one and claude the helper's.
                if !self.headers_helper.is_empty() && self.headers.keys().any(|name| name.eq_ignore_ascii_case("authorization")) {
                    return Err("Authorization is in headers and headers_helper is set too: keep one of them".into());
                }
            }
        }
        Ok(())
    }
}

/// Strictly decodes an `mcps.yaml` document already in hand, checks its
/// version and validates it.
pub(crate) fn parse_library(data: &[u8]) -> Result<McpLibrary, Error> {
    let library: McpLibrary = decode(data).map_err(|e| Error::invalid(format!("mcps.yaml: {e}")))?;
    if library.version != LIBRARY_VERSION {
        return Err(Error::invalid(format!("mcps.yaml: version must be {LIBRARY_VERSION}, got {}", library.version)));
    }
    library.validate()?;
    Ok(library)
}

/// Reads and validates `mcps.yaml` at `path`. A missing file returns an
/// error for which [`Error::is_not_found`] is true.
pub fn load_library(path: &Path) -> Result<McpLibrary, Error> {
    let raw = fs::read(path).map_err(|e| Error::io(format!("read mcps.yaml {}", path.display()), e))?;
    parse_library(&raw).map_err(|e| Error::invalid(format!("mcps.yaml {}: {e}", path.display())))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server(configure: impl FnOnce(&mut McpServer)) -> McpServer {
        let mut server = McpServer::default();
        configure(&mut server);
        server
    }

    fn map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
    }

    #[test]
    fn stdio_requires_command() {
        assert!(server(|s| s.r#type = "stdio".into()).validate().is_err());
        assert!(
            server(|s| {
                s.r#type = "stdio".into();
                s.command = "npx".into();
            })
            .validate()
            .is_ok()
        );
    }

    #[test]
    fn empty_type_defaults_to_stdio() {
        assert!(server(|s| s.command = "npx".into()).validate().is_ok());
        assert!(McpServer::default().validate().is_err());
    }

    #[test]
    fn stdio_rejects_url_and_headers() {
        assert!(
            server(|s| {
                s.command = "npx".into();
                s.url = "http://example.com".into();
            })
            .validate()
            .is_err()
        );
        assert!(
            server(|s| {
                s.command = "npx".into();
                s.headers = map(&[("a", "b")]);
            })
            .validate()
            .is_err()
        );
    }

    #[test]
    fn remote_types_require_url() {
        for kind in ["http", "sse"] {
            assert!(server(|s| s.r#type = kind.into()).validate().is_err());
            assert!(
                server(|s| {
                    s.r#type = kind.into();
                    s.url = "http://example.com".into();
                })
                .validate()
                .is_ok()
            );
        }
    }

    #[test]
    fn remote_types_reject_command_args_and_env() {
        let remote = |configure: fn(&mut McpServer)| {
            server(|s| {
                s.r#type = "http".into();
                s.url = "http://example.com".into();
                configure(s);
            })
        };
        assert!(remote(|s| s.command = "npx".into()).validate().is_err());
        assert!(remote(|s| s.args = vec!["x".into()]).validate().is_err());
        assert!(remote(|s| s.env = map(&[("a", "b")])).validate().is_err());
    }

    #[test]
    fn a_headers_helper_is_for_remote_servers_and_excludes_a_static_authorization() {
        let remote = |kind: &str, header: &str| {
            server(|s| {
                s.r#type = kind.into();
                s.url = "http://example.com".into();
                s.headers = map(&[(header, "x")]);
                s.headers_helper = "print-headers".into();
            })
        };
        for kind in ["http", "sse"] {
            assert_eq!(remote(kind, "X-Org").validate(), Ok(()));
            for name in ["Authorization", "authorization", "AUTHORIZATION"] {
                assert!(remote(kind, name).validate().unwrap_err().contains("keep one of them"), "{kind} {name}");
            }
        }
        let stdio = server(|s| {
            s.command = "npx".into();
            s.headers_helper = "print-headers".into();
        });
        assert_eq!(stdio.validate().unwrap_err(), "stdio does not accept headers_helper");
    }

    #[test]
    fn invalid_type_is_rejected() {
        let err = server(|s| {
            s.r#type = "carrier-pigeon".into();
            s.command = "npx".into();
        })
        .validate()
        .unwrap_err();
        assert_eq!(err, "invalid type \"carrier-pigeon\"");
    }

    #[test]
    fn library_validate() {
        assert!(McpLibrary { version: 1, servers: BTreeMap::new() }.validate().is_ok());

        let empty_id = McpLibrary { version: 1, servers: BTreeMap::from([(String::new(), server(|s| s.command = "npx".into()))]) };
        assert!(empty_id.validate().is_err());

        let broken = McpLibrary { version: 1, servers: BTreeMap::from([("broken".to_owned(), server(|s| s.r#type = "http".into()))]) };
        let err = broken.validate().unwrap_err().to_string();
        assert_eq!(err, "mcps.yaml: server \"broken\": http requires url");
    }

    #[test]
    fn round_trips_through_yaml() {
        let lib = parse_library(
            br#"version: 1
servers:
  home-assistant:
    title: Home Assistant
    type: http
    url: http://homeassistant.local:8123/mcp
    headers:
      Authorization: "Bearer token"
  local-tool:
    command: npx
    args: ["-y", "@example/mcp"]
    env:
      TOKEN: abc
"#,
        )
        .unwrap();
        assert_eq!(lib.servers.len(), 2);
        let ha = &lib.servers["home-assistant"];
        assert_eq!(ha.r#type, "http");
        assert_eq!(ha.headers["Authorization"], "Bearer token");
        let tool = &lib.servers["local-tool"];
        assert_eq!(tool.args, ["-y", "@example/mcp"]);
        assert_eq!(tool.env["TOKEN"], "abc");
    }

    #[test]
    fn strict_decode_rejects_unknown_keys() {
        assert!(parse_library(b"version: 1\nservers: {}\nfoo: bar\n").is_err());
        assert!(parse_library(b"version: 1\nservers:\n  a:\n    command: x\n    nope: 1\n").is_err());
    }

    #[test]
    fn missing_file_is_not_found() {
        let dir = tempfile::tempdir().unwrap();
        let err = load_library(&dir.path().join("mcps.yaml")).unwrap_err();
        assert!(err.is_not_found());
    }
}
